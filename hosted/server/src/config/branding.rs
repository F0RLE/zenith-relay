use axum::body::Bytes;
use resvg::{tiny_skia, usvg};
use ring::digest;
use serde::Deserialize;
use std::{
    env,
    fs::{self, File},
    io::Cursor,
    path::Path,
};
use zenith_relay_core::bounded_read;

const MAX_FILE: u64 = 512 * 1024;
const MAX_SIDE: u32 = 512;
pub(crate) const LOGO_PATH: &str = "/api/hosted/v1/public/logo";

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Branding {
    pub name: String,
    pub logo: Option<String>,
}

impl Default for Branding {
    fn default() -> Self {
        Self {
            name: "Relay Hosted".into(),
            logo: None,
        }
    }
}

#[derive(Clone)]
pub struct BrandLogo {
    pub(crate) png: Bytes,
    pub(crate) url: String,
}

impl Branding {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        let name = &self.name;
        if name.trim() != name
            || !(1..=64).contains(&name.chars().count())
            || name.chars().any(char::is_control)
        {
            return Err("invalid branding name");
        }
        if self
            .logo
            .as_deref()
            .is_some_and(|file| LogoFormat::from_filename(file).is_none())
        {
            return Err("branding.logo must be a PNG or SVG filename in branding/");
        }
        Ok(())
    }

    pub fn load_logo(&self) -> Option<BrandLogo> {
        let file = self.logo.as_deref()?;
        let logo = env::var_os("ZENITH_RELAY_HOSTED_CONFIG")
            .and_then(|config| read_logo(Path::new(&config), file));
        if logo.is_none() {
            eprintln!("relay-hosted: branding logo is missing or invalid; using the default mark");
        }
        logo
    }
}

enum LogoFormat {
    Png,
    Svg,
}

impl LogoFormat {
    fn from_filename(file: &str) -> Option<Self> {
        let (stem, extension) = file.rsplit_once('.')?;
        if !(1..=64).contains(&stem.len())
            || !stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        if extension.eq_ignore_ascii_case("png") {
            Some(Self::Png)
        } else if extension.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else {
            None
        }
    }
}

fn read_logo(config: &Path, file: &str) -> Option<BrandLogo> {
    let format = LogoFormat::from_filename(file)?;
    let parent = config
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = fs::canonicalize(parent).ok()?.join("branding");
    let directory = fs::symlink_metadata(&dir).ok()?;
    if !directory.is_dir() {
        return None;
    }
    let path = dir.join(file);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject directory junctions as well as file reparse points.
        if (metadata.file_attributes() | directory.file_attributes()) & 0x400 != 0 {
            return None;
        }
    }
    let bytes = bounded_read::read_bytes(File::open(path).ok()?, MAX_FILE).ok()?;
    let png = match format {
        LogoFormat::Png => clean_png(&bytes),
        LogoFormat::Svg => render_svg(&bytes),
    }?;
    let hash = digest::digest(&digest::SHA256, &png);
    Some(BrandLogo {
        png: Bytes::from(png),
        url: format!("{LOGO_PATH}?v={}", hex::encode(hash.as_ref())),
    })
}

fn render_svg(bytes: &[u8]) -> Option<Vec<u8>> {
    use usvg::roxmltree::{Document, ParsingOptions};
    let doc = Document::parse_with_options(
        std::str::from_utf8(bytes).ok()?,
        ParsingOptions {
            nodes_limit: 16_384,
            ..Default::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if !root.has_tag_name(("http://www.w3.org/2000/svg", "svg")) {
        return None;
    }
    let options = usvg::Options {
        // Publish pixels only. Never resolve files, URLs or embedded images.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&doc, &options).ok()?;
    let size = tree.size();
    let scale = MAX_SIDE as f32 / size.width().max(size.height());
    if !scale.is_finite() {
        return None;
    }
    let side = |units: f32| (units * scale).round().clamp(1., MAX_SIDE as f32) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(side(size.width()), side(size.height()))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    if !pixmap.pixels().iter().any(|pixel| pixel.alpha() != 0) {
        return None;
    }
    pixmap.encode_png().ok()
}

fn clean_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: 4 * 1024 * 1024,
        },
    );
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info().ok()?;
    if !(1..=MAX_SIDE).contains(&header.width) || !(1..=MAX_SIDE).contains(&header.height) {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    if reader.info().animation_control.is_some() {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    reader.finish().ok()?;

    // Publish pixels, not comments, ancillary chunks or trailing bytes.
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, frame.width, frame.height);
    encoder.set_color(frame.color_type);
    encoder.set_depth(frame.bit_depth);
    let mut writer = encoder.write_header().ok()?;
    writer
        .write_image_data(&pixels[..frame.buffer_size()])
        .ok()?;
    writer.finish().ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_relay_hosted_and_the_builtin_mark() {
        let sample = include_str!("../../config.example.toml");
        let without_name = sample.replace("name = \"Relay Hosted\"", "");
        for config in [
            sample.to_owned(),
            without_name.clone(),
            without_name.replace("[branding]", ""),
        ] {
            let brand = crate::config::Config::parse(&config).unwrap().branding;
            assert_eq!(brand.name, "Relay Hosted");
            assert!(brand.logo.is_none());
        }
    }

    #[test]
    fn config_accepts_only_local_png_and_svg_filenames() {
        let sample = include_str!("../../config.example.toml");
        let with_logo = |name| sample.replace("# logo = \"logo.svg\"", &format!("logo = '{name}'"));
        for file in ["my-brand_2.png", "mark.svg", "mark.SVG"] {
            assert_eq!(
                crate::config::Config::parse(&with_logo(file))
                    .unwrap()
                    .branding
                    .logo
                    .as_deref(),
                Some(file)
            );
        }
        for invalid in [
            "../key.svg",
            "https://media.example/logo.svg",
            "C:\\logo.png",
            "logo.svgz",
            "logo.html",
            ".png",
            "logo .png",
        ] {
            assert_eq!(
                crate::config::Config::parse(&with_logo(invalid)).err(),
                Some("branding.logo must be a PNG or SVG filename in branding/"),
                "{invalid}",
            );
        }
    }

    #[test]
    fn svg_is_rendered_once_to_bounded_pixels_with_the_original_aspect_ratio() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let branding = dir.path().join("branding");
        fs::create_dir(&branding).unwrap();
        let file = branding.join("site.svg");
        let load = || read_logo(&config, "site.svg");
        let svg = |fill: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4000 2000" onload="ignored()">
                <title>Discard this</title><script>ignored()</script>
                <rect width="4000" height="2000" fill="{fill}"/>
            </svg>"#
            )
        };
        fs::write(&file, svg("#123456")).unwrap();
        let logo = load().unwrap();
        let mut reader = png::Decoder::new(Cursor::new(&logo.png))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.width, frame.height), (512, 256));
        assert_eq!(&pixels[..4], &[0x12, 0x34, 0x56, 255]);
        assert_eq!(logo.url, load().unwrap().url);
        fs::write(&file, svg("#654321")).unwrap();
        assert_ne!(logo.url, load().unwrap().url);
    }

    #[test]
    fn invalid_or_empty_svg_does_not_replace_the_builtin_mark() {
        for input in [
            "<svg",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><svg/></html>"#,
            r#"<!DOCTYPE svg [<!ENTITY label "hi">]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><title>&label;</title><rect width="10" height="10"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><image href="https://media.example/logo.svg" width="20" height="20"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><image href="data:image/svg+xml,%3Csvg%20xmlns=%22http://www.w3.org/2000/svg%22%20width=%2220%22%20height=%2220%22%3E%3Crect%20width=%2220%22%20height=%2220%22/%3E%3C/svg%3E" width="20" height="20"/></svg>"#,
        ] {
            assert!(render_svg(input.as_bytes()).is_none(), "{input}");
        }
    }

    fn fixture_png(width: u32, animated: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .add_text_chunk("Comment".into(), "Discard me".into())
            .unwrap();
        if animated {
            encoder.set_animated(1, 0).unwrap();
        }
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&vec![80; width as usize * 4])
            .unwrap();
        writer.finish().unwrap();
        bytes
    }

    #[test]
    fn publishes_only_bounded_static_png_pixels_and_versions_the_url() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let branding = dir.path().join("branding");
        fs::create_dir(&branding).unwrap();
        let file = branding.join("site.png");
        let load = || read_logo(&config, "site.png");
        assert!(load().is_none());
        let mut original = fixture_png(2, false);
        original.extend(b"trailing data");
        fs::write(&file, &original).unwrap();
        let logo = load().unwrap();
        assert_eq!(logo.url, load().unwrap().url);
        assert!(logo.url.starts_with(&format!("{LOGO_PATH}?v=")));
        assert!(!logo.png.windows(4).any(|chunk| chunk == b"tEXt"));
        let mut reader = png::Decoder::new(Cursor::new(&logo.png))
            .read_info()
            .unwrap();
        let mut pixels = [0; 8];
        assert_eq!(reader.next_frame(&mut pixels).unwrap().width, 2);
        assert_eq!(pixels, [80; 8]);

        fs::write(&file, fixture_png(3, false)).unwrap();
        assert_ne!(load().unwrap().url, logo.url);
        for rejected in [
            fixture_png(MAX_SIDE + 1, false),
            fixture_png(2, true),
            original[..32].to_vec(),
            b"<svg></svg>".to_vec(),
            vec![0; MAX_FILE as usize + 1],
        ] {
            fs::write(&file, rejected).unwrap();
            assert!(load().is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_files_and_branding_directories() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        let png = other.join("site.png");
        fs::write(&png, fixture_png(2, false)).unwrap();
        let branding = dir.path().join("branding");
        symlink(&other, &branding).unwrap();
        assert!(read_logo(&config, "site.png").is_none());
        fs::remove_file(&branding).unwrap();
        fs::create_dir(&branding).unwrap();
        symlink(&png, branding.join("site.png")).unwrap();
        assert!(read_logo(&config, "site.png").is_none());
    }
}
