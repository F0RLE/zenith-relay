use serde::{Deserialize, Serialize};
use std::io::Cursor;
use zune_core::{bytestream::ZCursor, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

pub(super) const MAX_SIDE: u32 = 2048;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct Dimensions {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl Dimensions {
    pub(super) fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    fn bounded(self) -> bool {
        (1..=MAX_SIDE).contains(&self.width) && (1..=MAX_SIDE).contains(&self.height)
    }
}

pub(super) fn inspect(
    bytes: &[u8],
    accepts: impl Fn(Dimensions) -> bool,
) -> Option<(&'static str, Dimensions)> {
    let accepts = |size: Dimensions| size.bounded() && accepts(size);
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82") {
        Some(("image/png", check_png(bytes, accepts)?))
    } else if bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9") {
        Some(("image/jpeg", check_jpeg(bytes, accepts)?))
    } else {
        None
    }
}

pub(super) fn encode_gray_png(
    width: u32,
    height: u32,
    pixels: &[u8],
) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(bytes)
}

fn check_png(bytes: &[u8], accepts: impl FnOnce(Dimensions) -> bool) -> Option<Dimensions> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: 8 * 1024 * 1024,
        },
    );
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    let info = decoder.read_header_info().ok()?;
    let size = Dimensions::new(info.width, info.height);
    if !accepts(size) {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    if reader.info().animation_control.is_some() {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    reader.next_frame(&mut pixels).ok()?;
    reader.finish().ok().map(|()| size)
}

fn check_jpeg(bytes: &[u8], accepts: impl FnOnce(Dimensions) -> bool) -> Option<Dimensions> {
    let options = DecoderOptions::new_safe()
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize)
        .set_strict_mode(true);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    let size = Dimensions::new(width.try_into().ok()?, height.try_into().ok()?);
    if !accepts(size) {
        return None;
    }
    decoder.decode().ok().map(|_| size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    #[test]
    fn decodes_pixels_and_rejects_bad_dimensions_or_corruption() {
        fn png(width: u32, height: u32, animated: bool) -> Vec<u8> {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(png::ColorType::Grayscale);
            if animated {
                encoder.set_animated(1, 0).unwrap();
            }
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&vec![135; (width * height) as usize])
                .unwrap();
            writer.finish().unwrap();
            bytes
        }
        let mut square = png(2, 2, false);
        let square_only = |size: Dimensions| size.width == size.height;
        assert_eq!(
            inspect(&square, square_only),
            Some(("image/png", Dimensions::new(2, 2)))
        );
        let idat = square
            .windows(4)
            .position(|chunk| chunk == b"IDAT")
            .unwrap();
        square[idat + 5] ^= 0x80;
        assert_eq!(inspect(&square, square_only), None);
        assert_eq!(inspect(&png(2, 3, false), square_only), None);
        assert_eq!(
            inspect(&png(2, MAX_SIDE, false), |_| true),
            Some(("image/png", Dimensions::new(2, MAX_SIDE)))
        );
        assert_eq!(inspect(&png(2, MAX_SIDE + 1, false), |_| true), None);
        assert_eq!(inspect(&png(2, 2, true), |_| true), None);
        assert_eq!(inspect(b"\xff\xd8\xff\0\xff\xd9", square_only), None);
        let jpeg = STANDARD
            .decode(include_str!("../../../tests/support/image-pixel-jpeg.b64").trim())
            .unwrap();
        assert_eq!(
            inspect(&jpeg, square_only),
            Some(("image/jpeg", Dimensions::new(1, 1)))
        );
    }
}
