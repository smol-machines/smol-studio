//! Owned subprocess fixture; never opens a user's Docker config or keychain.
use std::{fs, io::{self, Read}, path::PathBuf};
fn main() {
    let root = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let mut input = String::new(); io::stdin().read_to_string(&mut input).unwrap();
    let action = std::env::args().nth(1).unwrap();
    let path = match action.as_str() {
        "list" => root.join("list.json"),
        "get" => {
            if root.join("fail-get").exists() { eprintln!("fixture-secret access denied"); std::process::exit(1); }
            if let Ok(expected) = fs::read_to_string(root.join("expected-get")) {
                if input.trim() != expected { std::process::exit(2); }
            }
            root.join("credential.json")
        },
        "store" => {
            if root.join("fail-store").exists() { eprintln!("fixture-secret must not escape"); std::process::exit(1); }
            fs::write(root.join("credential.json"), input).unwrap();
            fs::copy(root.join("stored-list.json"), root.join("list.json")).unwrap();
            if root.join("concurrent-path").exists() {
                let target = PathBuf::from(fs::read_to_string(root.join("concurrent-path")).unwrap());
                fs::write(target, fs::read(root.join("concurrent-content")).unwrap()).unwrap();
            }
            if root.join("fail-verification").exists() { fs::write(root.join("credential.json"), b"{}").unwrap(); }
            return;
        }
        _ => std::process::exit(2),
    };
    match fs::read_to_string(path) { Ok(value) => print!("{value}"), Err(_) => { if action == "get" { println!("credentials not found in native keychain"); } std::process::exit(1) } }
}
