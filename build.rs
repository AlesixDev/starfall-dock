//! Embeds the app icon in the executable.

fn main() {
    println!("cargo:rerun-if-changed=assets/logo.ico");
    if let Err(e) = winresource::WindowsResource::new()
        .set_icon("assets/logo.ico")
        .compile()
    {
        panic!("could not embed the icon: {e}");
    }
}
