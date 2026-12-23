// SPDX-License-Identifier: GPL-3.0-only
//! Signs release files for the app's updater: `skill-sign <file>...` writes
//! `<file>.sig` beside each, in the format the app checks
//! (`skill-app/src/updater.rs`) and the Tauri builds' updater checked —
//! base64 of a minisign signature file, made with the release key.
//!
//! The key: `SKILL_SIGNING_PRIVATE_KEY` (or `TAURI_SIGNING_PRIVATE_KEY`, its
//! name before) — base64 of a minisign secret-key file — and its password in
//! `SKILL_SIGNING_PRIVATE_KEY_PASSWORD` (or `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`).

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// The first of `names` set in the environment (and not empty).
fn env(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
}

/// The secret key from its base64 form and password.
pub fn secret_key(base64_key: &str, password: Option<String>) -> Result<minisign::SecretKey, String> {
    let text = STANDARD
        .decode(base64_key.trim())
        .map_err(|e| format!("the key is not base64: {e}"))?;
    let text = String::from_utf8(text).map_err(|e| format!("the key is not text: {e}"))?;
    minisign::SecretKeyBox::from_string(&text)
        .and_then(|b| b.into_secret_key(Some(password.unwrap_or_default())))
        .map_err(|e| format!("the key: {e}"))
}

/// The signature of `data` as the updaters read it.
pub fn sign(sk: &minisign::SecretKey, data: &[u8], file_name: &str, now: u64) -> Result<String, String> {
    let trusted = format!("timestamp:{now}\tfile:{file_name}");
    let sig = minisign::sign(
        None,
        sk,
        data,
        Some(&trusted),
        Some("signature from the NeuroSkill release key"),
    )
    .map_err(|e| format!("signing: {e}"))?;
    Ok(STANDARD.encode(sig.to_string()))
}

fn run(files: &[String]) -> Result<(), String> {
    if files.is_empty() {
        return Err("usage: skill-sign <file>...".into());
    }
    let key = env(&["SKILL_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY"])
        .ok_or("SKILL_SIGNING_PRIVATE_KEY is not set")?;
    let password = env(&[
        "SKILL_SIGNING_PRIVATE_KEY_PASSWORD",
        "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
    ]);
    let sk = secret_key(&key, password)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for f in files {
        let path = Path::new(f);
        let data = std::fs::read(path).map_err(|e| format!("{f}: {e}"))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let sig = sign(&sk, &data, &name, now)?;
        let out = format!("{f}.sig");
        std::fs::write(&out, sig).map_err(|e| format!("{out}: {e}"))?;
        println!("signed {f} -> {out}");
    }
    Ok(())
}

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&files) {
        eprintln!("skill-sign: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key made as `tauri signer generate` makes one (an encrypted minisign
    /// secret-key file, base64), signing as the release does, checks out
    /// with the verifier the app uses, against the public key in its form.
    #[test]
    fn signatures_check_out_as_the_app_checks_them() {
        // Ed25519, as the release key is (minisign 0.11 defaults to SLH-DSA).
        let kp =
            minisign::KeyPair::generate_encrypted_keypair(minisign::KeyAlgorithm::Ed25519, Some("pw".into())).unwrap();
        let sk_b64 = STANDARD.encode(kp.sk.to_box(None).unwrap().to_string());
        let pk_b64 = STANDARD.encode(kp.pk.to_box().unwrap().to_string());

        let sk = secret_key(&sk_b64, Some("pw".into())).unwrap();
        let data = b"NeuroSkill_0.1.4_aarch64.app.tar.gz contents";
        let sig_b64 = sign(&sk, data, "NeuroSkill_0.1.4_aarch64.app.tar.gz", 1).unwrap();

        // As skill-app's updater: base64 → minisign text, for both.
        let text = |b: &str| String::from_utf8(STANDARD.decode(b).unwrap()).unwrap();
        let pk = minisign_verify::PublicKey::decode(&text(&pk_b64)).unwrap();
        let sig = minisign_verify::Signature::decode(&text(&sig_b64)).unwrap();
        pk.verify(data, &sig, false).unwrap();
        assert!(pk.verify(b"tampered", &sig, false).is_err());

        assert!(
            secret_key(&sk_b64, Some("wrong".into())).is_err(),
            "the password is checked"
        );
    }
}
