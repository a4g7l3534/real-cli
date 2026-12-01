use arboard::{Clipboard, ImageData};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_RAW_IMAGE_BYTES: usize = 256 * 1024 * 1024;
const MAX_PNG_BYTES: usize = 20 * 1024 * 1024;
const MAX_IMAGES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub data: String,
    pub mime_type: &'static str,
    pub width: usize,
    pub height: usize,
}

static ATTACHMENTS: OnceLock<Mutex<Vec<Attachment>>> = OnceLock::new();

fn attachments() -> &'static Mutex<Vec<Attachment>> {
    ATTACHMENTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn normalize_text(text: String) -> Result<String, String> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(format!(
            "el texto supera el limite de {} MB",
            MAX_TEXT_BYTES / 1024 / 1024
        ));
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.is_empty() {
        return Err("el portapapeles contiene texto vacio".to_string());
    }
    Ok(text)
}

fn encode_image(image: ImageData<'_>) -> Result<Attachment, String> {
    if image.width == 0 || image.height == 0 {
        return Err("la imagen del portapapeles no tiene dimensiones validas".to_string());
    }
    let expected = image
        .width
        .checked_mul(image.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("las dimensiones de la imagen son demasiado grandes")?;
    if expected != image.bytes.len() {
        return Err(format!(
            "la imagen RGBA tiene {} bytes, pero {}x{} necesita {expected}",
            image.bytes.len(),
            image.width,
            image.height
        ));
    }
    if expected > MAX_RAW_IMAGE_BYTES {
        return Err(format!(
            "la imagen supera el limite de {} MB sin comprimir",
            MAX_RAW_IMAGE_BYTES / 1024 / 1024
        ));
    }
    let width = u32::try_from(image.width).map_err(|_| "el ancho de la imagen no cabe en PNG")?;
    let height = u32::try_from(image.height).map_err(|_| "el alto de la imagen no cabe en PNG")?;
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| format!("no pude crear el PNG: {error}"))?;
        writer
            .write_image_data(image.bytes.as_ref())
            .map_err(|error| format!("no pude codificar la imagen: {error}"))?;
    }
    if encoded.len() > MAX_PNG_BYTES {
        return Err(format!(
            "el PNG supera el limite de {} MB",
            MAX_PNG_BYTES / 1024 / 1024
        ));
    }
    Ok(Attachment {
        data: BASE64_STANDARD.encode(encoded),
        mime_type: "image/png",
        width: image.width,
        height: image.height,
    })
}

fn queue_image(image: Attachment) -> Result<String, String> {
    let marker = format!("[imagen pegada: {}x{}]", image.width, image.height);
    let mut pending = attachments().lock().map_err(|error| error.to_string())?;
    if pending.len() >= MAX_IMAGES {
        return Err(format!(
            "cada mensaje admite como maximo {MAX_IMAGES} imagenes"
        ));
    }
    pending.push(image);
    Ok(marker)
}

pub fn paste() -> Result<String, String> {
    let mut last_error = String::from("el portapapeles no contiene texto ni una imagen compatible");
    for attempt in 0..3 {
        match Clipboard::new() {
            Ok(mut clipboard) => {
                let image_error = match clipboard.get_image() {
                    Ok(image) => return queue_image(encode_image(image)?),
                    Err(error) => error.to_string(),
                };
                match clipboard.get_text() {
                    Ok(text) => return normalize_text(text),
                    Err(error) => last_error = format!("imagen: {image_error}; texto: {error}"),
                }
            }
            Err(error) => last_error = error.to_string(),
        }
        if attempt < 2 {
            thread::sleep(Duration::from_millis(15));
        }
    }
    Err(format!("no pude leer el portapapeles: {last_error}"))
}

pub fn take() -> Vec<Attachment> {
    attachments()
        .lock()
        .map(|mut pending| std::mem::take(&mut *pending))
        .unwrap_or_default()
}

pub fn clear() {
    if let Ok(mut pending) = attachments().lock() {
        pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn text_is_normalized_without_losing_lines() {
        assert_eq!(
            normalize_text("uno\r\ndos\rtres".to_string()).unwrap(),
            "uno\ndos\ntres"
        );
    }

    #[test]
    fn valid_rgba_is_encoded_as_png() {
        let attachment = encode_image(ImageData {
            width: 1,
            height: 1,
            bytes: Cow::Borrowed(&[255, 0, 0, 255]),
        })
        .unwrap();
        let decoded = BASE64_STANDARD.decode(attachment.data).unwrap();
        assert_eq!(&decoded[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(
            (attachment.width, attachment.height, attachment.mime_type),
            (1, 1, "image/png")
        );
    }

    #[test]
    fn malformed_rgba_is_rejected() {
        let error = encode_image(ImageData {
            width: 2,
            height: 2,
            bytes: Cow::Borrowed(&[0; 4]),
        })
        .unwrap_err();
        assert!(error.contains("necesita 16"));
    }
}
