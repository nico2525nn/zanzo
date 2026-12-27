// 実行ファイルにアイコンと版の情報を付ける。各 crate の build.rs から取り込む。
fn resource(description: &str, extra: &str) {
    println!("cargo:rerun-if-changed=../../assets");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let out = std::env::var("OUT_DIR").unwrap();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let commas = version.replace('.', ",");
    let rc = format!(
        r#"1 ICON "../../assets/zanzo.ico"
{extra}
1 VERSIONINFO
FILEVERSION {commas},0
PRODUCTVERSION {commas},0
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo" BEGIN BLOCK "040904b0" BEGIN
    VALUE "ProductName", "Zanzo"
    VALUE "FileDescription", "{description}"
    VALUE "ProductVersion", "{version}"
    VALUE "FileVersion", "{version}"
    VALUE "LegalCopyright", "MIT License"
  END END
  BLOCK "VarFileInfo" BEGIN VALUE "Translation", 0x409, 1200 END
END
"#
    );
    std::fs::write(format!("{out}/zanzo.rc"), rc).unwrap();
    let ok = std::process::Command::new("x86_64-w64-mingw32-windres").args([&format!("{out}/zanzo.rc"), "-O", "coff", "-o", &format!("{out}/zanzo.res.o")]).status();
    assert!(ok.is_ok_and(|s| s.success()), "windres");
    println!("cargo:rustc-link-arg-bins={out}/zanzo.res.o");
}
