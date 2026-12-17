//! Offline signing and activation steps for a Browser version directory.

use ed25519_dalek::{Signer, SigningKey};
use olo_browser_engine::package::{self, Installation};
use std::{env, fs::File, io::Write, path::PathBuf};
use zeroize::Zeroizing;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    olo_crash::install();
    let mut args = env::args_os().skip(1);
    let op = args.next().ok_or("Expected prepare, develop, verify or activate")?;
    let root = PathBuf::from(args.next().ok_or("Expected a package directory")?);
    let destination = args.next().map(PathBuf::from);
    if args.next().is_some() || (op == "activate") != destination.is_some() {
        return Err("Only activate takes a destination directory".into());
    }
    if op == "prepare" {
        package::prepare(&root)?;
    } else if op == "develop" && cfg!(any(debug_assertions, feature = "development")) {
        let mut seed = Zeroizing::new([0; 32]);
        getrandom::fill(seed.as_mut()).map_err(|_| "No randomness for the development signature")?;
        let signer = SigningKey::from_bytes(&seed);
        let signed = signer.sign(&package::prepare(&root)?);
        let mut out = File::create_new(root.join(package::SIGNATURE))?;
        out.write_all(&signed.to_bytes())?;
        out.sync_all()?;
        println!("{}", hex::encode(signer.verifying_key().to_bytes()));
    } else if op == "verify" || op == "activate" {
        let set = Installation::verify(&root)?;
        if let Some(base) = destination {
            set.activate(&base)?;
        }
        println!("{}  {} bytes", set.digest, set.bytes);
    } else {
        return Err("Unknown or disabled Browser package operation".into());
    }
    Ok(())
}
