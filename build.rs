// exe にアイコンを埋め込む (Windows 上でビルドするときだけ)。
// クロス環境 (この VM の cargo check 等) では何もしない。
// TouchCursor 側の build.rs と同じ方式
fn main() {
    let host = std::env::var("HOST").unwrap_or_default();
    let target = std::env::var("TARGET").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if host == target && target_os == "windows" {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        // 製品名を明示する (未指定だとクレート名が
        // FileDescription / ProductName に入ってしまう)
        res.set("ProductName", "TouchCursorMCP");
        res.set("FileDescription", "TouchCursorMCP");
        // Common Controls v6 (ビジュアルスタイル)。無いと
        // ボタン等がクラシック描画になりダークテーマも効かない
        res.set_manifest(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>"#,
        );
        res.compile().expect("icon resource compile failed");
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
