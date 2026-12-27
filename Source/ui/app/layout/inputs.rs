//! What the generated code was made from. Shared by the generator, which
//! writes it down, and by build.rs, which refuses to compile stale code.
use std::{fs, io, path::Path};

/// Slint draws its own scroll bars differently on each system.
pub fn style(target: &str) -> &'static str {
    if target.contains("android") {
        "material"
    } else if target.contains("apple") {
        "cupertino"
    } else {
        "fluent"
    }
}

pub fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
}

pub const FOLDERS: [&str; 4] = ["ui", "lang", "images", "fonts"];

/// Every file that Slint may read, by its path inside ui/app.
pub fn list(app: &Path, audit: bool) -> io::Result<String> {
    fn add(app: &Path, name: &str, out: &mut String) -> io::Result<()> {
        let path = app.join(name);
        if path.is_dir() {
            let mut inside = fs::read_dir(path)?
                .map(|e| e.map(|e| format!("{name}/{}", e.file_name().to_string_lossy())))
                .collect::<io::Result<Vec<_>>>()?;
            inside.sort();
            return inside.iter().try_for_each(|n| add(app, n, out));
        }
        out.push_str(&format!("{:016x} {name}\n", hash(&fs::read(path)?)));
        Ok(())
    }
    let mut out = format!("audit {audit}\n");
    FOLDERS.iter().filter(|n| app.join(n).exists()).try_for_each(|n| add(app, n, &mut out))?;
    Ok(out)
}
