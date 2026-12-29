//! Packs the large parts of the page once, here, so that the NAS never has to.
use std::{env, fs, io::Write, path::Path};
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for f in ["../web/app.js", "../web/style.css", "../vendor/hls/package/dist/hls.min.js"] {
        println!("cargo:rerun-if-changed={f}");
        let to = Path::new(&env::var("OUT_DIR").unwrap()).join(format!("{}.gz", Path::new(f).file_name().unwrap().to_str().unwrap()));
        let mut z = flate2::write::GzEncoder::new(fs::File::create(to).unwrap(), flate2::Compression::best());
        z.write_all(&fs::read(f).unwrap()).unwrap(); z.finish().unwrap();
    }
}
