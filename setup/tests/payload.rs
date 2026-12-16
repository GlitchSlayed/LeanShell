#[path = "../payload.rs"]
mod payload;

use std::io::{self, Cursor, Read};

#[test]
fn packages_both_binaries_and_current_project_notices() {
    let mut data = Cursor::new(Vec::new());
    payload::write(&mut data, |name| match name {
        "leanshell.exe" => Ok(b"shell".as_slice()),
        "leanshell-settings.exe" => Ok(b"settings".as_slice()),
        other => panic!("unexpected file requested from the binary directory: {other}"),
    })
    .unwrap();

    let mut archive = zip::ZipArchive::new(data).unwrap();
    assert_eq!(archive.len(), 4);
    for (name, expected) in [
        ("leanshell.exe", b"shell".as_slice()),
        ("leanshell-settings.exe", b"settings".as_slice()),
        ("LICENSE", include_bytes!("../../LICENSE").as_slice()),
        ("README.md", include_bytes!("../../README.md").as_slice()),
    ] {
        let mut bytes = Vec::new();
        archive.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, expected, "{name}");
    }
}

#[test]
fn a_missing_or_empty_binary_fails_packaging() {
    for name in ["leanshell.exe", "leanshell-settings.exe"] {
        for missing in [true, false] {
            let error = payload::write(Cursor::new(Vec::new()), |file| {
                if file != name {
                    Ok(b"other".as_slice())
                } else if missing {
                    Err(io::Error::from(io::ErrorKind::NotFound))
                } else {
                    Ok(b"".as_slice())
                }
            })
            .unwrap_err();
            let expected = if missing {
                io::ErrorKind::NotFound
            } else {
                io::ErrorKind::InvalidData
            };
            assert_eq!(error.kind(), expected);
        }
    }
}
