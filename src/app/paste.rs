//! Pasting a screenshot into a ticket reply: the image on the clipboard is saved as a PNG
//! in a temporary folder and attached like any other file.

use std::path::PathBuf;

/// The clipboard's image as a PNG file, None when there's no image on it.
pub fn clipboard_image() -> Result<Option<PathBuf>, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Couldn't open the clipboard: {e}"))?;
    let image = match clipboard.get_image() {
        Ok(i) => i,
        Err(arboard::Error::ContentNotAvailable) => return Ok(None),
        Err(e) => return Err(format!("Couldn't read the image on the clipboard: {e}")),
    };
    let dir = std::env::temp_dir().join("hosting-bot-admin").join("pasted");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't save the image: {e}"))?;
    let name = format!("screenshot-{}.png", chrono::Local::now().format("%Y-%m-%d-%H%M%S"));
    let path = dir.join(name);
    let file = std::fs::File::create(&path).map_err(|e| format!("Couldn't save the image: {e}"))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), image.width as u32, image.height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut w| w.write_image_data(&image.bytes))
        .map_err(|e| format!("Couldn't save the image: {e}"))?;
    Ok(Some(path))
}
