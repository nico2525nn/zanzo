//! SQLite の薄い窓口。Windows に最初から入っているもの（winsqlite3.dll）を使うので、配るファイルは大きくならない。

use anyhow::{Context, Result, bail, ensure};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::{null, null_mut};

type Conn = *mut c_void;
type Stmt = *mut c_void;

#[cfg_attr(windows, link(name = "winsqlite3", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "sqlite3"))]
unsafe extern "C" {
    fn sqlite3_open_v2(path: *const c_char, db: *mut Conn, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_close(db: Conn) -> c_int;
    fn sqlite3_busy_timeout(db: Conn, ms: c_int) -> c_int;
    fn sqlite3_errmsg(db: Conn) -> *const c_char;
    fn sqlite3_exec(db: Conn, sql: *const c_char, each: *const c_void, arg: *mut c_void, error: *mut *mut c_char) -> c_int;
    fn sqlite3_prepare_v2(db: Conn, sql: *const c_char, len: c_int, stmt: *mut Stmt, tail: *mut *const c_char) -> c_int;
    fn sqlite3_finalize(stmt: Stmt) -> c_int;
    fn sqlite3_step(stmt: Stmt) -> c_int;
    fn sqlite3_bind_parameter_count(stmt: Stmt) -> c_int;
    fn sqlite3_bind_null(stmt: Stmt, i: c_int) -> c_int;
    fn sqlite3_bind_int64(stmt: Stmt, i: c_int, v: i64) -> c_int;
    fn sqlite3_bind_text(stmt: Stmt, i: c_int, v: *const c_char, len: c_int, free: isize) -> c_int;
    fn sqlite3_bind_blob(stmt: Stmt, i: c_int, v: *const c_void, len: c_int, free: isize) -> c_int;
    fn sqlite3_column_type(stmt: Stmt, i: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: Stmt, i: c_int) -> i64;
    fn sqlite3_column_blob(stmt: Stmt, i: c_int) -> *const c_void;
    fn sqlite3_column_bytes(stmt: Stmt, i: c_int) -> c_int;
}

const OK: c_int = 0;
const CORRUPT: c_int = 11;
const NOT_A_DB: c_int = 26;
const ROW: c_int = 100;
const DONE: c_int = 101;
const NULL: c_int = 5;
const READWRITE: c_int = 2;
const CREATE: c_int = 4;
/// 渡した文字列を、SQLite の側で写しておいてもらう。
const COPY: isize = -1;

#[derive(Clone, Copy)]
pub enum Value<'a> {
    Null,
    Int(i64),
    Text(&'a str),
    Blob(&'a [u8]),
}

impl From<i64> for Value<'_> {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}
impl From<u32> for Value<'_> {
    fn from(v: u32) -> Self {
        Self::Int(v.into())
    }
}
impl From<bool> for Value<'_> {
    fn from(v: bool) -> Self {
        Self::Int(v.into())
    }
}
impl<'a> From<&'a String> for Value<'a> {
    fn from(v: &'a String) -> Self {
        Self::Text(v)
    }
}
impl<'a> From<&'a Vec<u8>> for Value<'a> {
    fn from(v: &'a Vec<u8>) -> Self {
        Self::Blob(v)
    }
}
impl<'a> From<&'a Option<String>> for Value<'a> {
    fn from(v: &'a Option<String>) -> Self {
        v.as_deref().map_or(Self::Null, Self::Text)
    }
}

pub struct Db(Conn);

/// 一覧のファイル自体が壊れている。
#[derive(Debug)]
pub struct Broken(String);
impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "sqlite: {}", self.0)
    }
}
impl std::error::Error for Broken {}

impl Db {
    /// `create` でなければ、ファイルがないときは失敗する。
    pub fn open(path: &Path, create: bool) -> Result<Db> {
        let name = CString::new(path.to_str().context("unreadable path")?)?;
        let mut db = Db(null_mut());
        let r = unsafe { sqlite3_open_v2(name.as_ptr(), &mut db.0, READWRITE | if create { CREATE } else { 0 }, null()) };
        db.check(r)?;
        unsafe { sqlite3_busy_timeout(db.0, 5000) };
        db.exec("PRAGMA foreign_keys = ON")?;
        Ok(db)
    }

    fn check(&self, r: c_int) -> Result<()> {
        if r == OK {
            return Ok(());
        }
        ensure!(!self.0.is_null(), "sqlite: out of memory");
        let why = unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)) }.to_string_lossy().into_owned();
        // 上の桁は、細かい理由
        if [CORRUPT, NOT_A_DB].contains(&(r & 0xff)) {
            return Err(Broken(why).into());
        }
        bail!("sqlite: {why}")
    }

    /// 値のいらない文を、いくつでも続けて行う。
    pub fn exec(&self, sql: &str) -> Result<()> {
        let sql = CString::new(sql)?;
        self.check(unsafe { sqlite3_exec(self.0, sql.as_ptr(), null(), null_mut(), null_mut()) })
    }

    pub fn run(&self, sql: &str, values: &[Value]) -> Result<()> {
        self.rows(sql, values, |_| ()).map(drop)
    }

    pub fn rows<T>(&self, sql: &str, values: &[Value], mut each: impl FnMut(&Row) -> T) -> Result<Vec<T>> {
        let text = CString::new(sql)?;
        let mut s = Query(null_mut());
        self.check(unsafe { sqlite3_prepare_v2(self.0, text.as_ptr(), -1, &mut s.0, null_mut()) })?;
        ensure!(unsafe { sqlite3_bind_parameter_count(s.0) } as usize == values.len(), "wrong number of values: {sql}");
        for (i, v) in (1..).zip(values) {
            self.check(unsafe {
                match v {
                    Value::Null => sqlite3_bind_null(s.0, i),
                    Value::Int(v) => sqlite3_bind_int64(s.0, i, *v),
                    Value::Text(v) => sqlite3_bind_text(s.0, i, v.as_ptr().cast(), v.len().try_into()?, COPY),
                    Value::Blob(v) => sqlite3_bind_blob(s.0, i, v.as_ptr().cast(), v.len().try_into()?, COPY),
                }
            })?;
        }
        let mut out = Vec::new();
        loop {
            match unsafe { sqlite3_step(s.0) } {
                ROW => out.push(each(&Row(s.0, PhantomData))),
                DONE => return Ok(out),
                r => self.check(r)?,
            }
        }
    }
}

impl Drop for Db {
    /// 途中の取引は、閉じると取り消される。
    fn drop(&mut self) {
        unsafe { sqlite3_close(self.0) };
    }
}

struct Query(Stmt);

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { sqlite3_finalize(self.0) };
    }
}

/// 結果の1行。次の行へ進むまでだけ読める。
pub struct Row<'a>(Stmt, PhantomData<&'a ()>);

impl Row<'_> {
    pub fn is_null(&self, i: c_int) -> bool {
        unsafe { sqlite3_column_type(self.0, i) == NULL }
    }
    pub fn int(&self, i: c_int) -> i64 {
        unsafe { sqlite3_column_int64(self.0, i) }
    }
    pub fn blob(&self, i: c_int) -> Vec<u8> {
        unsafe {
            let p = sqlite3_column_blob(self.0, i);
            if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p.cast::<u8>(), sqlite3_column_bytes(self.0, i) as usize).to_vec() }
        }
    }
    pub fn text(&self, i: c_int) -> String {
        String::from_utf8_lossy(&self.blob(i)).into_owned()
    }
    pub fn maybe(&self, i: c_int) -> Option<String> {
        (!self.is_null(i)).then(|| self.text(i))
    }
}
