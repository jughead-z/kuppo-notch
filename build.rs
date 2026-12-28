//! Gives the exe its icon and version details by writing a Windows resource file directly,
//! so no resource compiler is needed.
use std::{env, fs, path::Path};

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn pad(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

/// One resource: numeric type and name, US English.
fn resource(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for v in [0xFFFF, kind, 0xFFFF, name, 0, 0, 0x1030, 0x0409] {
        out.extend(u16::to_le_bytes(v));
    }
    out.extend([0; 8]);
    out.extend(data);
    pad(out);
}

/// A node of the version block. `count` is the value's size in the unit its type calls for.
fn node(key: &str, value: &[u8], count: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    v.extend(count.to_le_bytes());
    v.extend((text as u16).to_le_bytes());
    v.extend(wide(key));
    pad(&mut v);
    v.extend(value);
    for c in children {
        pad(&mut v);
        v.extend(c);
    }
    let len = v.len() as u16;
    v[..2].copy_from_slice(&len.to_le_bytes());
    v
}

fn version_info() -> Vec<u8> {
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let n: Vec<u32> = version.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    let (high, low) = (n[0] << 16 | n[1], n[2] << 16);
    let fixed: Vec<u8> = [0xFEEF04BD, 0x10000, high, low, high, low, 0x3F, 0, 0x40004, 1, 0, 0, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let strings: Vec<_> = [
        ("CompanyName", "jughead-z"),
        ("FileDescription", "Notch"), // the name Task Manager shows
        ("InternalName", "notch"),
        ("LegalCopyright", "Copyright (C) 2026 jughead-z. GPL-3.0-only."),
        ("ProductName", "Kuppo Notch"),
        ("OriginalFilename", "Notch.exe"),
        ("FileVersion", &version),
        ("ProductVersion", &version),
    ]
    .map(|(k, v)| node(k, &wide(v), v.len() as u16 + 1, true, &[]))
    .into();
    let table = node("040904B0", &[], 0, true, &strings);
    let translation = node("Translation", &[0x09, 0x04, 0xB0, 0x04], 4, false, &[]);
    node(
        "VS_VERSION_INFO",
        &fixed,
        fixed.len() as u16,
        false,
        &[node("StringFileInfo", &[], 0, true, &[table]), node("VarFileInfo", &[], 0, true, &[translation])],
    )
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/notch.ico");
    let mut out = vec![];
    resource(&mut out, 0, 0, &[]);

    // An .ico is a list of images; a resource stores each one separately plus the list.
    let ico = fs::read("assets/notch.ico").unwrap();
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let e = &ico[6 + i as usize * 16..][..16];
        let number = |at: usize| u32::from_le_bytes(e[at..at + 4].try_into().unwrap()) as usize;
        resource(&mut out, 3, i + 1, &ico[number(12)..][..number(8)]);
        group.extend(&e[..12]);
        group.extend((i + 1).to_le_bytes());
    }
    resource(&mut out, 14, 1, &group);
    resource(&mut out, 16, 1, &version_info());
    // Current-looking buttons and lists in the setup window.
    let manifest = br#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency></assembly>"#;
    resource(&mut out, 24, 1, manifest);

    let path = Path::new(&env::var("OUT_DIR").unwrap()).join("notch.res");
    fs::write(&path, out).unwrap();
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
