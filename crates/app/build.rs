//! Puts the icon and the version into the Windows program file.

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/hand-open.cur");
    println!("cargo:rerun-if-changed=assets/hand-closed.cur");
    let version = env!("CARGO_PKG_VERSION");
    let numbers = format!("VERSION_NUMBERS={},0", version.replace('.', ","));
    let text = format!("VERSION_TEXT=\"{version}\"");
    embed_resource::compile("app.rc", [numbers, text])
        .manifest_optional()
        .expect("the resource compiler failed");
}
