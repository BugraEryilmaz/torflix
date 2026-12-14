//! Gives the Windows executable the Torflix icon, generated from
//! assets/torflix.svg by `torflix-release icons`.

fn main() {
    println!("cargo:rerun-if-changed=torflix.rc");
    println!("cargo:rerun-if-changed=../../assets/torflix.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("torflix.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("the Windows resource compiles");
    }
}
