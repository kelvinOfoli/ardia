use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const SECTIONS: [&str; 3] = ["not_applicable", "not_yet", "port_only"];

fn entries(root: &Path, section: &str) -> BTreeMap<String, String> {
    let directory = root.join(section);
    let listing = match fs::read_dir(&directory) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(error) => panic!("port fields: can't read {}: {error}", directory.display()),
    };
    let mut found = BTreeMap::new();
    for entry in listing {
        let entry = entry.unwrap_or_else(|error| {
            panic!("port fields: can't list {}: {error}", directory.display())
        });
        let Ok(name) = entry.file_name().into_string() else {
            panic!(
                "port fields: a file name in {} isn't UTF-8",
                directory.display()
            );
        };
        if name.starts_with('.') {
            continue;
        }
        let text = fs::read_to_string(entry.path()).unwrap_or_else(|error| {
            panic!(
                "port fields: can't read {}: {error}",
                entry.path().display()
            )
        });
        found.insert(name, text.trim_end_matches('\n').to_owned());
    }
    found
}

fn main() {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let root = PathBuf::from(manifest).join("port-fields");
    println!("cargo:rerun-if-changed={}", root.display());
    for section in SECTIONS {
        println!("cargo:rerun-if-changed={}", root.join(section).display());
    }
    let not_yet: Vec<String> = entries(&root, "not_yet").into_keys().collect();
    let document = serde_json::json!({
        "not_applicable": entries(&root, "not_applicable"),
        "not_yet": not_yet,
        "port_only": entries(&root, "port_only"),
    });
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("port-fields.json");
    let text = serde_json::to_string_pretty(&document).expect("port fields serialize");
    fs::write(&out, text)
        .unwrap_or_else(|error| panic!("port fields: can't write {}: {error}", out.display()));
}
