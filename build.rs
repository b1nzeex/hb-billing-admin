// Gives the exe the Hosting Bot icon and name in Explorer and the taskbar, and renders the
// flag and OS logo SVGs in assets/ to RGBA bitmaps the app embeds (egui can't draw SVG).
use std::{fmt::Write as _, fs, path::Path};

/// Flags are drawn at up to 2x their 16x12 display size; OS tiles at 2x up to 32 px.
const FLAG: (u32, u32) = (32, 24);
const OS: u32 = 64;

fn render(svg: &Path, w: u32, h: u32) -> Vec<u8> {
    let data = fs::read(svg).unwrap_or_else(|e| panic!("{}: {e}", svg.display()));
    let tree = resvg::usvg::Tree::from_data(&data, &Default::default(), &Default::default()).unwrap_or_else(|e| panic!("{}: {e}", svg.display()));
    let size = tree.size();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).unwrap();
    let transform = resvg::tiny_skia::Transform::from_scale(w as f32 / size.width(), h as f32 / size.height());
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.take() // premultiplied RGBA
}

/// Renders every SVG in `dir` into one blob, and returns its (name, offset) table.
fn sheet(dir: &str, w: u32, h: u32, out: &Path, blob: &str) -> Vec<(String, usize)> {
    println!("cargo:rerun-if-changed={dir}");
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "svg")).collect();
    names.sort_by_key(|p| p.file_stem().unwrap().to_owned());
    let mut bytes = Vec::new();
    let mut table = Vec::new();
    for path in names {
        table.push((path.file_stem().unwrap().to_string_lossy().into_owned(), bytes.len()));
        bytes.extend(render(&path, w, h));
    }
    fs::write(out.join(blob), bytes).unwrap();
    table
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/flags/countries.tsv");
    let out = std::env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);

    let flags = sheet("assets/flags", FLAG.0, FLAG.1, out, "flags.rgba");
    let os = sheet("assets/os", OS, OS, out, "os.rgba");
    let names = fs::read_to_string("assets/flags/countries.tsv").unwrap();

    let mut code = String::new();
    writeln!(code, "pub const FLAG_SIZE: [usize; 2] = [{}, {}];\npub const OS_SIZE: usize = {OS};", FLAG.0, FLAG.1).unwrap();
    writeln!(code, "pub static FLAG_BYTES: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/flags.rgba\"));").unwrap();
    writeln!(code, "pub static OS_BYTES: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/os.rgba\"));").unwrap();
    writeln!(code, "/// Country code (lowercase) and where its flag starts in FLAG_BYTES; sorted.\npub static FLAGS: &[(&str, usize)] = &{flags:?};").unwrap();
    writeln!(code, "/// OS logo name and where it starts in OS_BYTES; sorted.\npub static OS_LOGOS: &[(&str, usize)] = &{os:?};").unwrap();
    let mut pairs: Vec<(&str, &str)> = names.lines().filter_map(|l| l.split_once('\t')).collect();
    pairs.sort();
    writeln!(code, "/// Country code (lowercase) and name, sorted by code.\npub static COUNTRIES: &[(&str, &str)] = &{pairs:?};").unwrap();
    fs::write(out.join("art.rs"), code).unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Hosting Bot Admin");
        res.set("FileDescription", "Hosting Bot Admin");
        res.set("CompanyName", "Hosting Bot, LLC");
        res.compile().expect("couldn't add the app icon");
    }
}
