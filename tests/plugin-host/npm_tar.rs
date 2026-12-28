use serde_json::Value;
use std::io::Write;

pub fn pack(manifest: &Value, source: &str) -> Vec<u8> {
    pack_files(manifest, "index.js", source)
}

pub fn pack_files(manifest: &Value, filename: &str, source: &str) -> Vec<u8> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let manifest = manifest.to_string();
    for (name, data) in [
        ("package/package.json", manifest.as_str()),
        (&format!("package/{filename}"), source),
    ] {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..265].copy_from_slice(b"ustar\x0000");
        let sum: usize = header.iter().map(|&n| usize::from(n)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        gzip.write_all(&header).unwrap();
        gzip.write_all(data.as_bytes()).unwrap();
        gzip.write_all(&vec![0; (512 - data.len() % 512) % 512])
            .unwrap();
    }
    gzip.write_all(&[0; 1024]).unwrap();
    gzip.finish().unwrap()
}
