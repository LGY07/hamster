use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, time::Duration};

fn checksum(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn download(url: &str) -> Vec<u8> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(if url.ends_with(".exe") {
            300
        } else {
            30
        })))
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_resolve(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_per_write(Some(Duration::from_secs(30)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .user_agent("hamster-device-build")
        .build()
        .into();
    agent
        .get(url)
        .call()
        .unwrap_or_else(|error| panic!("USBip download failed for {url}: {error}"))
        .body_mut()
        .with_config()
        .limit(128 * 1024 * 1024)
        .read_to_vec()
        .expect("Failed to read USBip download")
}
pub fn run() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/usbip_win2.rs");
    println!("cargo:rerun-if-env-changed=HAMSTER_USBIP_REFRESH");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var_os("CARGO_FEATURE_USBIP_WIN2").is_none()
    {
        return;
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => panic!("USBip has no official installer for {other}"),
    };
    let release: serde_json::Value = serde_json::from_slice(&download(
        "https://api.github.com/repos/vadimgrn/usbip-win2/releases/latest",
    ))
    .expect("Invalid GitHub release metadata");
    let tag = release["tag_name"].as_str().expect("Missing release tag");
    let suffix = format!("-{arch}.exe");
    let asset = release["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|asset| {
            asset["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("USBip-") && name.ends_with(&suffix))
        })
        .expect("Latest USBip release has no installer for the target architecture");
    let url = asset["browser_download_url"].as_str().unwrap();
    assert!(url.starts_with("https://github.com/vadimgrn/usbip-win2/releases/download/"));
    let digest = asset["digest"]
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .expect("Official asset SHA-256 is required");
    let out = env::var_os("OUT_DIR").unwrap();
    let out = Path::new(&out);
    let installer = out.join("usbip-installer.exe");
    let valid = fs::read(&installer).is_ok_and(|bytes| checksum(&bytes) == digest);
    if !valid {
        let bytes = download(url);
        assert_eq!(
            bytes.len() as u64,
            asset["size"].as_u64().unwrap(),
            "USBip installer size mismatch"
        );
        assert_eq!(checksum(&bytes), digest, "USBip installer SHA-256 mismatch");
        fs::write(&installer, bytes).unwrap();
    }
    let license = download(&format!(
        "https://raw.githubusercontent.com/vadimgrn/usbip-win2/{tag}/LICENSE.txt"
    ));
    fs::write(out.join("usbip-LICENSE.txt"), license).unwrap();
    fs::write(
        out.join("usbip-build.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "version": tag, "architecture": arch, "url": url, "sha256": digest,
        }))
        .unwrap(),
    )
    .unwrap();
    println!("cargo:rustc-env=HAMSTER_USBIP_VERSION={tag}");
    println!("Embedding USBip {tag} ({arch}, SHA-256 {digest})");
}
