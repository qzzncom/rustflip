fn main() {
    let sources = [
        "native/print.m",
        "native/association.m",
        "native/clipboard.m",
        "native/file_actions.m",
    ];
    for source in sources {
        println!("cargo:rerun-if-changed={source}");
    }
    cc::Build::new()
        .files(sources)
        .flag("-fobjc-arc")
        .compile("kantu_native");
    for framework in [
        "AppKit",
        "Foundation",
        "ImageIO",
        "CoreGraphics",
        "UniformTypeIdentifiers",
        "QuickLookUI",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
