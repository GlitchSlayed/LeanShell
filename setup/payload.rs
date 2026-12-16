//! Build-time payload shared with the archive integration tests.

use std::io::{self, Read, Seek, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// The release directory contains binaries only. Take the license and README
/// from the same checkout as this builder, never a stale release directory.
pub fn write<W: Write + Seek, R: Read>(target: W, mut open: impl FnMut(&str) -> io::Result<R>) -> io::Result<()> {
    let mut archive = ZipWriter::new(target);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for name in ["leanshell.exe", "leanshell-settings.exe"] {
        let mut input = open(name)?;
        archive.start_file(name, options)?;
        if io::copy(&mut input, &mut archive)? == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{name} is empty")));
        }
    }
    archive.start_file("LICENSE", options)?;
    archive.write_all(include_bytes!("../LICENSE"))?;
    archive.start_file("README.md", options)?;
    archive.write_all(include_bytes!("../README.md"))?;
    archive.finish()?;
    Ok(())
}
