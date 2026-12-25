//! Puts the icon, the version and the manifest into the program file.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/icon.ico")
        .set_manifest_file("assets/app.manifest")
        .set("ProductName", "Frame Doctor")
        .set("FileDescription", "Frame Doctor")
        .set("OriginalFilename", "FrameDoctor.exe")
        .set("InternalName", "FrameDoctor");
    r.compile().expect("the icon and version of the program (needs the Windows SDK)");
}
