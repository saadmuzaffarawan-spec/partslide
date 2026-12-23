fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Styled controls, long paths and sharp text. The program starts without administrator
    // rights and asks for them itself.
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest(embed_manifest::new_manifest("PartSlide")).expect("cannot embed the manifest");
    }
}
