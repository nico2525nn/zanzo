//! 長い書き出しの、進み具合と中止。

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub struct Progress {
    done: AtomicU64,
    all: AtomicU64,
    stopped: AtomicBool,
}

impl Progress {
    /// 全部で `all` あることにして、始める。
    pub fn expect(&self, all: u64) {
        self.done.store(0, Relaxed);
        self.all.store(all, Relaxed);
    }
    /// ここまで済んだ。やり直しで戻っても、見せる値は戻さない。
    pub fn reach(&self, done: u64) {
        self.done.fetch_max(done, Relaxed);
    }
    /// 済んだ割合（0〜0.99）。まだ分からなければ 0。
    pub fn part(&self) -> f32 {
        let all = self.all.load(Relaxed).max(1);
        (self.done.load(Relaxed) as f64 / all as f64).min(0.99) as f32
    }
    pub fn stop(&self) {
        self.stopped.store(true, Relaxed);
    }
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Relaxed)
    }
}

thread_local! {
    static NOW: RefCell<Option<Arc<Progress>>> = const { RefCell::new(None) };
}

/// `f` の間に、このスレッドがファイルに書いた量を `p` に足す。
pub fn during<T>(p: &Arc<Progress>, f: impl FnOnce() -> T) -> T {
    struct Back(Option<Arc<Progress>>);
    impl Drop for Back {
        fn drop(&mut self) {
            NOW.set(self.0.take());
        }
    }
    let _back = Back(NOW.replace(Some(p.clone())));
    f()
}

/// `n` バイト書いた。中止されていたら失敗する。
pub(crate) fn wrote(n: usize) -> std::io::Result<()> {
    NOW.with_borrow(|p| match p {
        Some(p) if p.is_stopped() => Err(std::io::ErrorKind::Interrupted.into()),
        Some(p) => {
            p.done.fetch_add(n as u64, Relaxed);
            Ok(())
        }
        None => Ok(()),
    })
}
