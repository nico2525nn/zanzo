include!("../../assets/build.rs");
fn main() {
    resource("Zanzo Setup", "1 24 \"../../assets/dialogs.manifest\"");
    // 入れる中身。pack.sh が作る
    println!("cargo:rerun-if-env-changed=ZANZO_PAYLOAD");
    let payload = std::env::var("ZANZO_PAYLOAD").unwrap_or_default();
    let to = format!("{}/payload", std::env::var("OUT_DIR").unwrap());
    if payload.is_empty() {
        std::fs::write(to, []).unwrap();
    } else {
        println!("cargo:rerun-if-changed={payload}");
        std::fs::copy(payload, to).unwrap();
    }
}
