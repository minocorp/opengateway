use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

fn main() -> io::Result<()> {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dist = manifest_dir.join("../../ui/dist");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default());
    let out_file = out_dir.join("ui_assets.rs");

    {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "cargo:rerun-if-changed={}", dist.display())?;
        writeln!(stdout, "cargo:rerun-if-env-changed=OPENGATEWAY_REQUIRE_UI")?;
    }

    let index = dist.join("index.html");
    let require_ui = env::var("OPENGATEWAY_REQUIRE_UI").is_ok_and(|value| value == "1");
    if !index.is_file() {
        if require_ui {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "ui/dist/index.html missing while OPENGATEWAY_REQUIRE_UI=1; run `pnpm --dir ui build` first",
            ));
        }
        fs::write(&out_file, "const ASSETS: &[Asset] = &[];\n")?;
        return Ok(());
    }

    let mut files = Vec::new();
    collect(&dist, &dist, &mut files)?;
    files.sort();

    {
        let mut stdout = io::stdout().lock();
        for rel in &files {
            writeln!(
                stdout,
                "cargo:rerun-if-changed={}",
                dist.join(rel).display()
            )?;
        }
    }

    let mut code = String::from("const ASSETS: &[Asset] = &[\n");
    for rel in &files {
        let ext = Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        if matches!(ext.as_deref(), Some("gz" | "map")) {
            continue;
        }
        let full = dist.join(rel);
        let gz_path = PathBuf::from(format!("{}.gz", full.display()));
        let content_type = mime(ext.as_deref());
        let immutable = rel.starts_with("assets/");
        let full_str = full.to_string_lossy();
        let gz_expr = if gz_path.is_file() {
            format!("Some(include_bytes!({:?}))", gz_path.to_string_lossy())
        } else {
            "None".to_owned()
        };
        let bytes = fs::read(&full)?;
        let etag = fnv1a_hex(&bytes);
        writeln!(
            code,
            "    Asset {{ path: {rel:?}, content_type: {content_type:?}, etag: {etag:?}, immutable: {immutable}, bytes: include_bytes!({full_str:?}), gzip: {gz_expr} }},"
        )
        .ok();
    }
    code.push_str("];\n");
    fs::write(&out_file, code)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out)?;
        } else if path.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

fn mime(ext: Option<&str>) -> &'static str {
    match ext {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("json") => "application/json; charset=utf-8",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        _ => "application/octet-stream",
    }
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("\"{hash:016x}\"")
}
