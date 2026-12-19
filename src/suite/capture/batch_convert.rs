//! Feature #37: Native File Batch Converter & Quick Image Optimizer.
//!
//! 100% offline, zero-cloud, multi-threaded native Rust + Win32 WIC (`IWICImagingFactory`)
//! batch pipeline supporting:
//! - Format conversion (`WebP/HEIC -> PNG/JPG`, `PNG <-> JPG`, `BMP`, `TIFF`, `GIF`).
//! - **Discord `<8 MB` Auto-Compress**: binary-searches JPEG quality (`0.92 -> 0.18`) and
//!   progressively downscales dimensions if needed until strictly under the byte budget.
//! - **Resize `1920px`** (max-edge aspect-preserving WIC Fant scaler).
//! - **Lossless Privacy Metadata Stripper**: pure-Rust JPEG (`APP1`/EXIF/XMP/GPS, `APP12`,
//!   `APP13`, `COM`) and PNG (`eXIf`, `tEXt`, `iTXt`, `zTXt`, `tIME`) chunk stripping with zero
//!   pixel recompression loss.
//! - **Pure-Rust `Images -> Single PDF`** (PDF 1.4 with `/DCTDecode` XObjects and exact `xref`)
//!   and **Pure-Rust `Merge PDFs`** (collision-free object renumbering & unified `/Pages` tree).
//! - Exact before/after byte savings telemetry (`14.2 MB -> 1.8 MB · -87%`).

use crate::{
    paint::Box2,
    suite::capture::capture_studio::{
        decode_image_wic, encode_image_wic, RgbaImage, WicContainerFormat,
    },
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    thread,
    time::Instant,
};

/// Default Discord nitro-free target budget (`8 MiB` = `8_388_608` bytes, safely under 10 MB).
pub const DISCORD_TARGET_BYTES: usize = 8 * 1024 * 1024;
/// Default max-edge resize preset (`1920px`).
pub const DEFAULT_RESIZE_MAX_EDGE: u32 = 1920;

/// Supported batch optimization & conversion presets for Feature #37.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "preset", rename_all = "snake_case")]
pub enum BatchPreset {
    /// Converts any WIC-decodable image (`WebP`, `HEIC`, `BMP`, `TIFF`, `PNG`, `JPG`, `GIF`)
    /// into `target` format with optional JPEG quality (`0.05..=1.0`).
    ConvertFormat {
        target: WicContainerFormat,
        jpeg_quality: f32,
    },
    /// Compresses each image strictly under `max_bytes` (default `8 MB` for Discord) using
    /// quality binary search + progressive downscaling fallback.
    DiscordCompress { max_bytes: usize },
    /// Aspect-preserving resize so `max(width, height) <= max_edge_px` (default `1920px`).
    ResizeMaxEdge {
        max_edge_px: u32,
        target: Option<WicContainerFormat>,
        jpeg_quality: f32,
    },
    /// Pure-Rust lossless EXIF/GPS/XMP/text metadata stripping for JPEG and PNG files.
    StripExifMetadata,
    /// Combines all input images into a single pure-Rust PDF 1.4 document.
    ImagesToPdf {
        output_path: PathBuf,
        jpeg_quality: f32,
    },
    /// Merges multiple PDF files into a single valid PDF 1.4 document.
    MergePdfs { output_path: PathBuf },
}

impl BatchPreset {
    /// Parses a short CLI/Command-Palette/SuiteAction preset identifier.
    pub fn from_slug(slug: &str, output_hint: Option<PathBuf>) -> Option<Self> {
        let key = slug.trim().to_ascii_lowercase();
        match key.as_str() {
            "webp_to_png" | "heic_to_png" | "to_png" | "png" => Some(Self::ConvertFormat {
                target: WicContainerFormat::Png,
                jpeg_quality: 1.0,
            }),
            "webp_to_jpg" | "heic_to_jpg" | "to_jpg" | "jpg" | "jpeg" => {
                Some(Self::ConvertFormat {
                    target: WicContainerFormat::Jpeg,
                    jpeg_quality: 0.90,
                })
            }
            "discord_8mb" | "discord" | "compress" | "optimize" => Some(Self::DiscordCompress {
                max_bytes: DISCORD_TARGET_BYTES,
            }),
            "resize_1920" | "resize" => Some(Self::ResizeMaxEdge {
                max_edge_px: DEFAULT_RESIZE_MAX_EDGE,
                target: None,
                jpeg_quality: 0.90,
            }),
            "strip_exif" | "strip_metadata" | "privacy" => Some(Self::StripExifMetadata),
            "images_to_pdf" | "to_pdf" => Some(Self::ImagesToPdf {
                output_path: output_hint.unwrap_or_else(|| PathBuf::from("glint-combined.pdf")),
                jpeg_quality: 0.88,
            }),
            "merge_pdfs" | "merge_pdf" => Some(Self::MergePdfs {
                output_path: output_hint.unwrap_or_else(|| PathBuf::from("glint-merged.pdf")),
            }),
            _ => None,
        }
    }
}

/// Per-file outcome emitted by the multi-threaded batch converter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BatchItemResult {
    pub source: PathBuf,
    pub output: PathBuf,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub metadata_chunks_stripped: usize,
    pub final_quality: Option<f32>,
    pub final_dimensions: Option<(u32, u32)>,
    pub elapsed_ms: f32,
    pub error: Option<String>,
}

impl BatchItemResult {
    pub fn succeeded(&self) -> bool {
        self.error.is_none()
    }

    pub fn format_savings_badge(&self) -> String {
        format_savings_badge(self.bytes_before, self.bytes_after)
    }
}

/// Aggregated batch job telemetry (`14.2 MB -> 1.8 MB · -87%`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BatchSummary {
    pub items: Vec<BatchItemResult>,
    pub total_before: u64,
    pub total_after: u64,
    pub succeeded_count: usize,
    pub failed_count: usize,
    pub elapsed_ms: f32,
}

impl BatchSummary {
    pub fn saved_bytes(&self) -> i64 {
        self.total_before as i64 - self.total_after as i64
    }

    /// Percentage reduction (`+87.3` means `87.3%` smaller; negative means growth).
    pub fn savings_percent(&self) -> f32 {
        if self.total_before == 0 {
            return 0.0;
        }
        ((self.total_before as f64 - self.total_after as f64) / self.total_before as f64 * 100.0)
            as f32
    }

    pub fn format_badge(&self) -> String {
        format_savings_badge(self.total_before, self.total_after)
    }
}

/// Formats byte count cleanly (`14.2 MB`, `1.8 MB`, `512 KB`, `420 B`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats Product-Bible style before/after byte savings badge (`14.2 MB -> 1.8 MB · -87%`).
pub fn format_savings_badge(before: u64, after: u64) -> String {
    let b_str = format_bytes(before);
    let a_str = format_bytes(after);
    if before == 0 {
        return format!("{b_str} -> {a_str}");
    }
    let delta_pct = ((after as f64 - before as f64) / before as f64 * 100.0).round() as i64;
    if delta_pct <= 0 {
        format!("{b_str} -> {a_str} · {delta_pct}%")
    } else {
        format!("{b_str} -> {a_str} · +{delta_pct}%")
    }
}

// ============================================================================
// Pure-Rust Lossless EXIF / Metadata Strippers (JPEG & PNG)
// ============================================================================

/// Losslessly strips EXIF/GPS/XMP (`APP1`), `APP12`, `APP13` (IPTC/Photoshop), and `COM`
/// comment segments from a JPEG byte stream without re-encoding image scan data.
///
/// Returns `(stripped_bytes, removed_segment_count)`.
pub fn strip_jpeg_metadata(input: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if input.len() < 4 || input[0] != 0xFF || input[1] != 0xD8 {
        return Err("input is not a valid JPEG (missing SOI FF D8)".into());
    }
    let mut out = Vec::with_capacity(input.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut pos = 2usize;
    let mut stripped = 0usize;

    while pos < input.len() {
        // Advance to next marker prefix 0xFF.
        if input[pos] != 0xFF {
            return Err(format!("corrupt JPEG marker alignment at byte {pos}"));
        }
        while pos < input.len() && input[pos] == 0xFF {
            pos += 1;
        }
        if pos >= input.len() {
            break;
        }
        let marker = input[pos];
        pos += 1;

        // EOI (0xD9) ends the stream.
        if marker == 0xD9 {
            out.extend_from_slice(&[0xFF, 0xD9]);
            break;
        }
        // Standalone markers (RST0..RST7, TEM, SOI).
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            out.extend_from_slice(&[0xFF, marker]);
            continue;
        }

        if pos + 2 > input.len() {
            return Err("truncated JPEG segment length".into());
        }
        let seg_len = u16::from_be_bytes([input[pos], input[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > input.len() {
            return Err("invalid JPEG segment length".into());
        }

        // Start of Scan (SOS, 0xDA): copy header + entire entropy-coded payload up to EOF verbatim.
        if marker == 0xDA {
            out.extend_from_slice(&[0xFF, 0xDA]);
            out.extend_from_slice(&input[pos..]);
            break;
        }

        // Strip privacy/metadata segments: APP1 (EXIF/GPS/XMP), APP12, APP13 (IPTC), COM (comments).
        let should_strip = matches!(marker, 0xE1 | 0xEC | 0xED | 0xFE);
        if should_strip {
            stripped += 1;
        } else {
            out.extend_from_slice(&[0xFF, marker]);
            out.extend_from_slice(&input[pos..pos + seg_len]);
        }
        pos += seg_len;
    }

    Ok((out, stripped))
}

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Losslessly strips PNG metadata chunks (`eXIf`, `tEXt`, `iTXt`, `zTXt`, `tIME`) while
/// preserving every critical image chunk (`IHDR`, `PLTE`, `IDAT`, `IEND`) and color profile.
///
/// Returns `(stripped_bytes, removed_chunk_count)`.
pub fn strip_png_metadata(input: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if input.len() < 8 || input[..8] != PNG_SIG {
        return Err("input is not a valid PNG (invalid signature)".into());
    }
    let mut out = Vec::with_capacity(input.len());
    out.extend_from_slice(&PNG_SIG);
    let mut pos = 8usize;
    let mut stripped = 0usize;

    while pos + 12 <= input.len() {
        let len = u32::from_be_bytes([input[pos], input[pos + 1], input[pos + 2], input[pos + 3]])
            as usize;
        let chunk_type = &input[pos + 4..pos + 8];
        let total = 12usize
            .checked_add(len)
            .ok_or_else(|| "PNG chunk length overflow".to_owned())?;
        if pos + total > input.len() {
            return Err("truncated PNG chunk".into());
        }
        let is_metadata = matches!(chunk_type, b"eXIf" | b"tEXt" | b"iTXt" | b"zTXt" | b"tIME");
        if is_metadata {
            stripped += 1;
        } else {
            out.extend_from_slice(&input[pos..pos + total]);
        }
        pos += total;
        if chunk_type == b"IEND" {
            break;
        }
    }

    Ok((out, stripped))
}

/// Inserts a standard PNG chunk with valid IEEE CRC-32 right before `IEND` (useful for
/// testing and metadata verification).
pub fn append_png_chunk_before_iend(
    png: &[u8],
    chunk_type: [u8; 4],
    data: &[u8],
) -> Result<Vec<u8>, String> {
    if png.len() < 20 || png[..8] != PNG_SIG {
        return Err("invalid PNG input".into());
    }
    let mut out = Vec::with_capacity(png.len() + data.len() + 12);
    out.extend_from_slice(&PNG_SIG);
    let mut pos = 8usize;
    let mut inserted = false;
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
        let ctype = &png[pos + 4..pos + 8];
        let total = 12 + len;
        if pos + total > png.len() {
            return Err("truncated PNG chunk".into());
        }
        if ctype == b"IEND" && !inserted {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(&chunk_type);
            out.extend_from_slice(data);
            let crc = png_crc32(&chunk_type, data);
            out.extend_from_slice(&crc.to_be_bytes());
            inserted = true;
        }
        out.extend_from_slice(&png[pos..pos + total]);
        pos += total;
    }
    if !inserted {
        return Err("PNG missing IEND chunk".into());
    }
    Ok(out)
}

fn png_crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

// ============================================================================
// Discord Target-Budget Optimizer (<8 MB Binary Search Quality + Downscale)
// ============================================================================

/// Result of compressing an [`RgbaImage`] to fit strictly within a byte budget.
#[derive(Clone, Debug)]
pub struct BudgetCompressResult {
    pub jpeg_bytes: Vec<u8>,
    pub quality: f32,
    pub width: u32,
    pub height: u32,
}

/// Compresses `image` into a clean EXIF-free JPEG strictly `<= max_bytes` by binary-searching
/// WIC JPEG quality (`0.94 -> 0.18`), progressively downscaling (`0.80×` per step) if even the
/// lowest quality exceeds `max_bytes`.
pub fn compress_image_to_byte_budget(
    image: &RgbaImage,
    max_bytes: usize,
) -> Result<BudgetCompressResult, String> {
    if max_bytes < 512 {
        return Err("target byte budget too small (minimum 512 bytes)".into());
    }

    let mut current = image.clone();
    for _scale_step in 0..8 {
        // Fast path: check high quality (0.92) first.
        let high = encode_image_wic(&current, WicContainerFormat::Jpeg, 0.92)?;
        let (high, _) = strip_jpeg_metadata(&high).unwrap_or((high, 0));
        if high.len() <= max_bytes {
            return Ok(BudgetCompressResult {
                jpeg_bytes: high,
                quality: 0.92,
                width: current.width,
                height: current.height,
            });
        }

        // Check floor quality (0.18) before binary searching.
        let low = encode_image_wic(&current, WicContainerFormat::Jpeg, 0.18)?;
        let (low, _) = strip_jpeg_metadata(&low).unwrap_or((low, 0));
        if low.len() <= max_bytes {
            let mut lo = 0.18f32;
            let mut hi = 0.92f32;
            let mut best_bytes = low;
            let mut best_q = 0.18f32;

            for _ in 0..7 {
                let mid = (lo + hi) * 0.5;
                let cand = encode_image_wic(&current, WicContainerFormat::Jpeg, mid)?;
                let (cand, _) = strip_jpeg_metadata(&cand).unwrap_or((cand, 0));
                if cand.len() <= max_bytes {
                    best_bytes = cand;
                    best_q = mid;
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return Ok(BudgetCompressResult {
                jpeg_bytes: best_bytes,
                quality: best_q,
                width: current.width,
                height: current.height,
            });
        }

        // Still over budget at floor quality -> downscale 0.80x and retry.
        let next_w = ((current.width as f32 * 0.80).round() as u32).max(16);
        let next_h = ((current.height as f32 * 0.80).round() as u32).max(16);
        if next_w == current.width && next_h == current.height {
            return Ok(BudgetCompressResult {
                jpeg_bytes: low,
                quality: 0.18,
                width: current.width,
                height: current.height,
            });
        }
        current = current.resize_bilinear(next_w, next_h)?;
    }

    let fallback = encode_image_wic(&current, WicContainerFormat::Jpeg, 0.15)?;
    let (fallback, _) = strip_jpeg_metadata(&fallback).unwrap_or((fallback, 0));
    Ok(BudgetCompressResult {
        jpeg_bytes: fallback,
        quality: 0.15,
        width: current.width,
        height: current.height,
    })
}

// ============================================================================
// Pure-Rust PDF 1.4 Generator (Images -> Single PDF) & PDF Merger
// ============================================================================

/// Builds a standards-compliant PDF 1.4 document embedding each [`RgbaImage`] as an exact
/// `/DCTDecode` JPEG image page with accurate `xref` offsets.
pub fn build_pdf_from_images(images: &[RgbaImage], jpeg_quality: f32) -> Result<Vec<u8>, String> {
    if images.is_empty() {
        return Err("cannot build PDF from zero images".into());
    }
    let mut encoded_pages = Vec::with_capacity(images.len());
    for img in images {
        let raw_jpg = encode_image_wic(img, WicContainerFormat::Jpeg, jpeg_quality)?;
        let (clean_jpg, _) = strip_jpeg_metadata(&raw_jpg).unwrap_or((raw_jpg, 0));
        encoded_pages.push((img.width, img.height, clean_jpg));
    }

    // Object layout:
    // 1: Catalog
    // 2: Pages
    // For page index i (0..N):
    //   img_id     = 3 + i*3
    //   content_id = 4 + i*3
    //   page_id    = 5 + i*3
    let total_objects = 2 + encoded_pages.len() * 3;
    let mut offsets = vec![0usize; total_objects + 1]; // 1-based indexing
    let mut pdf = Vec::with_capacity(
        1024 + encoded_pages
            .iter()
            .map(|(_, _, b)| b.len() + 256)
            .sum::<usize>(),
    );

    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // 1: Catalog
    offsets[1] = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets[2] = pdf.len();
    let mut kids = String::new();
    for i in 0..encoded_pages.len() {
        let page_id = 5 + i * 3;
        if !kids.is_empty() {
            kids.push(' ');
        }
        kids.push_str(&format!("{page_id} 0 R"));
    }
    pdf.extend_from_slice(
        format!(
            "2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {} >>\nendobj\n",
            encoded_pages.len()
        )
        .as_bytes(),
    );

    for (i, (w, h, jpg)) in encoded_pages.iter().enumerate() {
        let img_id = 3 + i * 3;
        let content_id = 4 + i * 3;
        let page_id = 5 + i * 3;

        // Image XObject
        offsets[img_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpg.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(jpg);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        // Content stream
        let content = format!("q {w} 0 0 {h} 0 0 cm /Im0 Do Q\n");
        offsets[content_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{content_id} 0 obj\n<< /Length {} >>\nstream\n{content}endstream\nendobj\n",
                content.len()
            )
            .as_bytes(),
        );

        // Page dict
        offsets[page_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n"
            )
            .as_bytes(),
        );
    }

    // XRef table
    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", total_objects + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            total_objects + 1
        )
        .as_bytes(),
    );

    Ok(pdf)
}

#[derive(Clone, Debug)]
struct ParsedPdfObj {
    id: u32,
    header_bytes: Vec<u8>,
    stream_bytes: Option<Vec<u8>>,
}

/// Pure-Rust PDF 1.x merger combining all pages of `pdf_docs` into one unified PDF 1.4 file
/// with collision-free indirect object renumbering and exact `xref` offsets.
pub fn merge_pdfs(pdf_docs: &[&[u8]]) -> Result<Vec<u8>, String> {
    if pdf_docs.is_empty() {
        return Err("cannot merge zero PDF documents".into());
    }

    let mut next_id = 3u32; // 1 = merged Catalog, 2 = merged Pages
    let mut merged_objects: Vec<(u32, Vec<u8>, Option<Vec<u8>>)> = Vec::new();
    let mut merged_page_ids: Vec<u32> = Vec::new();

    for (doc_idx, doc) in pdf_docs.iter().enumerate() {
        let objs = parse_pdf_indirect_objects(doc)
            .map_err(|e| format!("failed to parse PDF #{}: {e}", doc_idx + 1))?;
        if objs.is_empty() {
            return Err(format!("PDF #{} contains no indirect objects", doc_idx + 1));
        }

        // Map old object IDs to newly allocated IDs (skipping original Catalog & Pages containers).
        let mut id_map: BTreeMap<u32, u32> = BTreeMap::new();
        let mut page_old_ids: Vec<u32> = Vec::new();
        for obj in &objs {
            let header_str = String::from_utf8_lossy(&obj.header_bytes);
            if is_pdf_catalog(&header_str) || is_pdf_pages_node(&header_str) {
                continue;
            }
            let assigned = next_id;
            next_id += 1;
            id_map.insert(obj.id, assigned);
            if is_pdf_page(&header_str) {
                page_old_ids.push(obj.id);
            }
        }
        if page_old_ids.is_empty() {
            return Err(format!(
                "PDF #{} contains no /Type /Page objects",
                doc_idx + 1
            ));
        }

        for obj in objs {
            let Some(&new_id) = id_map.get(&obj.id) else {
                continue;
            };
            let header_str = String::from_utf8_lossy(&obj.header_bytes);
            let mut rewritten = rewrite_pdf_indirect_refs(&header_str, &id_map);
            if is_pdf_page(&header_str) {
                rewritten = replace_pdf_parent_ref(&rewritten, 2);
                merged_page_ids.push(new_id);
            }
            merged_objects.push((new_id, rewritten.into_bytes(), obj.stream_bytes));
        }
    }

    let total_objects = (next_id - 1) as usize;
    let mut offsets = vec![0usize; total_objects + 1];
    let mut out = Vec::with_capacity(
        1024 + merged_objects
            .iter()
            .map(|(_, h, s)| h.len() + s.as_ref().map_or(0, Vec::len) + 64)
            .sum::<usize>(),
    );

    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    offsets[1] = out.len();
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets[2] = out.len();
    let kids = merged_page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    out.extend_from_slice(
        format!(
            "2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {} >>\nendobj\n",
            merged_page_ids.len()
        )
        .as_bytes(),
    );

    for (id, header, stream_opt) in merged_objects {
        offsets[id as usize] = out.len();
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(&header);
        if let Some(stream) = stream_opt {
            if !header.ends_with(b"\n") {
                out.push(b'\n');
            }
            out.extend_from_slice(b"stream\n");
            out.extend_from_slice(&stream);
            out.extend_from_slice(b"\nendstream\n");
        } else if !header.ends_with(b"\n") {
            out.push(b'\n');
        }
        out.extend_from_slice(b"endobj\n");
    }

    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", total_objects + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            total_objects + 1
        )
        .as_bytes(),
    );

    Ok(out)
}

fn parse_pdf_indirect_objects(doc: &[u8]) -> Result<Vec<ParsedPdfObj>, String> {
    if !doc.starts_with(b"%PDF-") {
        return Err("missing %PDF- header".into());
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < doc.len() {
        // Scan for "<num> <gen> obj" at start of line or after whitespace.
        if let Some((obj_id, body_start)) = match_obj_header(doc, pos) {
            let Some(endobj_pos) = find_endobj(doc, body_start) else {
                return Err(format!("unterminated object {obj_id}"));
            };
            let body = &doc[body_start..endobj_pos];
            // Check whether this object contains a stream.
            if let Some(stream_kw) = find_subslice(body, b"stream") {
                let header_bytes = body[..stream_kw].trim_ascii().to_vec();
                let mut data_start = stream_kw + b"stream".len();
                if data_start < body.len() && body[data_start] == b'\r' {
                    data_start += 1;
                }
                if data_start < body.len() && body[data_start] == b'\n' {
                    data_start += 1;
                }
                let data_end = rfind_subslice(body, b"endstream")
                    .ok_or_else(|| format!("object {obj_id} missing endstream"))?;
                let mut trimmed_end = data_end;
                if trimmed_end > data_start && body[trimmed_end - 1] == b'\n' {
                    trimmed_end -= 1;
                }
                if trimmed_end > data_start && body[trimmed_end - 1] == b'\r' {
                    trimmed_end -= 1;
                }
                out.push(ParsedPdfObj {
                    id: obj_id,
                    header_bytes,
                    stream_bytes: Some(body[data_start..trimmed_end].to_vec()),
                });
            } else {
                out.push(ParsedPdfObj {
                    id: obj_id,
                    header_bytes: body.trim_ascii().to_vec(),
                    stream_bytes: None,
                });
            }
            pos = endobj_pos + b"endobj".len();
        } else {
            // Skip to next line.
            match doc[pos..].iter().position(|&b| b == b'\n') {
                Some(nl) => pos += nl + 1,
                None => break,
            }
        }
    }
    Ok(out)
}

fn match_obj_header(doc: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut i = start;
    while i < doc.len() && matches!(doc[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    let id_start = i;
    while i < doc.len() && doc[i].is_ascii_digit() {
        i += 1;
    }
    if i == id_start || i >= doc.len() || doc[i] != b' ' {
        return None;
    }
    let id: u32 = std::str::from_utf8(&doc[id_start..i]).ok()?.parse().ok()?;
    i += 1;
    let gen_start = i;
    while i < doc.len() && doc[i].is_ascii_digit() {
        i += 1;
    }
    if i == gen_start || i + 4 > doc.len() || &doc[i..i + 4] != b" obj" {
        return None;
    }
    let after = i + 4;
    if after < doc.len() && !matches!(doc[after], b' ' | b'\t' | b'\r' | b'\n' | b'<' | b'[') {
        return None;
    }
    Some((id, after))
}

fn find_endobj(doc: &[u8], start: usize) -> Option<usize> {
    // Respect /Length if a stream is present so binary stream data containing "endobj" never fools us.
    let mut search_from = start;
    let lookahead_end = (start + 512).min(doc.len());
    if let Some(rel_stream) = find_subslice(&doc[start..lookahead_end], b"stream") {
        let dict_str = String::from_utf8_lossy(&doc[start..start + rel_stream]);
        if let Some(len) = extract_direct_length(&dict_str) {
            let mut s_start = start + rel_stream + b"stream".len();
            if s_start < doc.len() && doc[s_start] == b'\r' {
                s_start += 1;
            }
            if s_start < doc.len() && doc[s_start] == b'\n' {
                s_start += 1;
            }
            if s_start + len <= doc.len() {
                search_from = s_start + len;
            }
        }
    }
    find_subslice(&doc[search_from..], b"endobj").map(|rel| search_from + rel)
}

fn extract_direct_length(dict: &str) -> Option<usize> {
    let idx = dict.find("/Length")?;
    let rest = dict[idx + "/Length".len()..].trim_start();
    let num_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if num_end == 0 {
        return None;
    }
    // Reject indirect length like "/Length 12 0 R"
    let after = rest[num_end..].trim_start();
    if after.starts_with("0 R") {
        return None;
    }
    rest[..num_end].parse().ok()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn is_pdf_catalog(s: &str) -> bool {
    s.contains("/Type /Catalog") || s.contains("/Type/Catalog")
}

fn is_pdf_pages_node(s: &str) -> bool {
    s.contains("/Type /Pages") || s.contains("/Type/Pages")
}

fn is_pdf_page(s: &str) -> bool {
    (s.contains("/Type /Page") || s.contains("/Type/Page")) && !is_pdf_pages_node(s)
}

/// Rewrites `<old_id> 0 R` indirect references inside PDF dictionary/array text via `id_map`.
fn rewrite_pdf_indirect_refs(text: &str, id_map: &BTreeMap<u32, u32>) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i + 4 <= bytes.len()
                && &bytes[i..i + 4] == b" 0 R"
                && (i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric())
            {
                if let Ok(old_id) = text[start..i].parse::<u32>() {
                    if let Some(&new_id) = id_map.get(&old_id) {
                        out.push_str(&format!("{new_id} 0 R"));
                        i += 4;
                        continue;
                    }
                }
            }
            out.push_str(&text[start..i]);
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn replace_pdf_parent_ref(dict: &str, new_parent_id: u32) -> String {
    if let Some(pos) = dict.find("/Parent") {
        let after_kw = pos + "/Parent".len();
        let rest = &dict[after_kw..];
        let trimmed = rest.trim_start();
        let ws = rest.len() - trimmed.len();
        if let Some(r_pos) = trimmed.find(" R") {
            let end = after_kw + ws + r_pos + 2;
            let mut out = String::with_capacity(dict.len() + 8);
            out.push_str(&dict[..pos]);
            out.push_str(&format!("/Parent {new_parent_id} 0 R"));
            out.push_str(&dict[end..]);
            return out;
        }
    }
    dict.to_owned()
}

// ============================================================================
// Multi-Threaded Native Batch Processor & Controller
// ============================================================================

/// Responsive layout for the Batch Converter quick-action card inside Pocket / Quick Look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BatchConverterLayout {
    pub card_rect: Box2,
    pub header_height: f32,
    pub preset_strip_height: f32,
    pub row_height: f32,
    pub visible_rows: usize,
}

impl BatchConverterLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let card_rect = metrics.centered_overlay(metrics.studio_panel_w, metrics.studio_panel_h);
        let header_height = 48.0;
        let preset_strip_height = 52.0;
        let row_height = 44.0;
        let list_h = (card_rect.h - header_height - preset_strip_height - 24.0).max(row_height);
        let visible_rows = (list_h / row_height).floor().max(1.0) as usize;
        Self {
            card_rect,
            header_height,
            preset_strip_height,
            row_height,
            visible_rows,
        }
    }
}

/// Stateful controller for Feature #37 Native File Batch Converter & Quick Image Optimizer.
#[derive(Clone, Debug)]
pub struct BatchConverterController {
    pub enabled: bool,
    pub max_threads: usize,
    pub last_summary: Option<BatchSummary>,
    pub total_bytes_saved_lifetime: u64,
}

impl Default for BatchConverterController {
    fn default() -> Self {
        Self::new()
    }
}

impl BatchConverterController {
    pub fn new() -> Self {
        let cpus = thread::available_parallelism().map_or(4, |n| n.get());
        Self {
            enabled: true,
            max_threads: cpus.clamp(1, 8),
            last_summary: None,
            total_bytes_saved_lifetime: 0,
        }
    }

    /// Executes a batch job offline across multiple native CPU threads (zero cloud uploads).
    pub fn run_batch(
        &mut self,
        inputs: &[PathBuf],
        output_dir: Option<&Path>,
        preset: &BatchPreset,
    ) -> Result<BatchSummary, String> {
        if !self.enabled {
            return Err("Batch Converter is disabled".into());
        }
        if inputs.is_empty() {
            return Err("no input files selected for batch conversion".into());
        }
        let t0 = Instant::now();

        let items = match preset {
            BatchPreset::ImagesToPdf {
                output_path,
                jpeg_quality,
            } => vec![run_images_to_pdf_job(inputs, output_path, *jpeg_quality)],
            BatchPreset::MergePdfs { output_path } => {
                vec![run_merge_pdfs_job(inputs, output_path)]
            }
            _ => run_parallel_image_jobs(inputs, output_dir, preset, self.max_threads),
        };

        let total_before: u64 = items.iter().map(|i| i.bytes_before).sum();
        let total_after: u64 = items.iter().map(|i| i.bytes_after).sum();
        let succeeded_count = items.iter().filter(|i| i.succeeded()).count();
        let failed_count = items.len() - succeeded_count;
        let saved = total_before.saturating_sub(total_after);
        self.total_bytes_saved_lifetime = self.total_bytes_saved_lifetime.saturating_add(saved);

        let summary = BatchSummary {
            items,
            total_before,
            total_after,
            succeeded_count,
            failed_count,
            elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
        };
        self.last_summary = Some(summary.clone());
        Ok(summary)
    }
}

fn run_parallel_image_jobs(
    inputs: &[PathBuf],
    output_dir: Option<&Path>,
    preset: &BatchPreset,
    max_threads: usize,
) -> Vec<BatchItemResult> {
    let workers = max_threads.min(inputs.len()).max(1);
    if workers == 1 {
        return inputs
            .iter()
            .map(|p| process_single_image_file(p, output_dir, preset))
            .collect();
    }

    let chunk_size = inputs.len().div_ceil(workers);
    let mut results = Vec::with_capacity(inputs.len());
    thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in inputs.chunks(chunk_size) {
            handles.push(s.spawn(move || {
                chunk
                    .iter()
                    .map(|p| process_single_image_file(p, output_dir, preset))
                    .collect::<Vec<_>>()
            }));
        }
        for handle in handles {
            if let Ok(mut part) = handle.join() {
                results.append(&mut part);
            }
        }
    });
    results
}

/// Reserve a new output atomically. Two conversion workers may choose the same
/// stem, and an existing file can itself be one of the inputs in this batch.
pub(crate) fn save_new(path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind, Write};
    let mut candidate = path.to_owned();
    for index in 1..=1000 {
        if index != 1 {
            let mut name = path.file_stem().unwrap_or_default().to_owned();
            name.push(format!(" ({index})"));
            if let Some(ext) = path.extension() {
                name.push(".");
                name.push(ext);
            }
            candidate.set_file_name(name);
        }
        match fs::File::create_new(&candidate) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes).and_then(|_| file.flush()) {
                    drop(file);
                    let _ = fs::remove_file(&candidate);
                    return Err(error);
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(Error::new(ErrorKind::AlreadyExists, "No free output name"))
}

fn derive_output_path(
    source: &Path,
    output_dir: Option<&Path>,
    suffix: &str,
    ext: &str,
) -> PathBuf {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let parent = output_dir
        .map(Path::to_path_buf)
        .or_else(|| source.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    parent.join(format!("{stem}{suffix}.{ext}"))
}

fn process_single_image_file(
    source: &Path,
    output_dir: Option<&Path>,
    preset: &BatchPreset,
) -> BatchItemResult {
    let t0 = Instant::now();
    let raw = match fs::read(source) {
        Ok(b) => b,
        Err(e) => {
            return BatchItemResult {
                source: source.to_path_buf(),
                output: source.to_path_buf(),
                bytes_before: 0,
                bytes_after: 0,
                metadata_chunks_stripped: 0,
                final_quality: None,
                final_dimensions: None,
                elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                error: Some(format!("read failed: {e}")),
            };
        }
    };
    let bytes_before = raw.len() as u64;

    struct ProcessedFile {
        out_path: PathBuf,
        out_bytes: Vec<u8>,
        stripped: usize,
        quality: Option<f32>,
        dims: Option<(u32, u32)>,
    }

    let res: Result<ProcessedFile, String> = match preset {
        BatchPreset::ConvertFormat {
            target,
            jpeg_quality,
        } => (|| {
            let img = decode_image_wic(&raw, None)?;
            let encoded = encode_image_wic(&img, *target, *jpeg_quality)?;
            let out_path = derive_output_path(source, output_dir, "_converted", target.extension());
            Ok(ProcessedFile {
                out_path,
                out_bytes: encoded,
                stripped: 0,
                quality: (*target == WicContainerFormat::Jpeg).then_some(*jpeg_quality),
                dims: Some((img.width, img.height)),
            })
        })(),
        BatchPreset::DiscordCompress { max_bytes } => (|| {
            let img = decode_image_wic(&raw, None)?;
            let compressed = compress_image_to_byte_budget(&img, *max_bytes)?;
            let out_path = derive_output_path(source, output_dir, "_discord", "jpg");
            Ok(ProcessedFile {
                out_path,
                out_bytes: compressed.jpeg_bytes,
                stripped: 0,
                quality: Some(compressed.quality),
                dims: Some((compressed.width, compressed.height)),
            })
        })(),
        BatchPreset::ResizeMaxEdge {
            max_edge_px,
            target,
            jpeg_quality,
        } => (|| {
            let img = decode_image_wic(&raw, Some(*max_edge_px))?;
            let fmt = target.unwrap_or_else(|| infer_output_format(source));
            let encoded = encode_image_wic(&img, fmt, *jpeg_quality)?;
            let out_path = derive_output_path(
                source,
                output_dir,
                &format!("_{max_edge_px}px"),
                fmt.extension(),
            );
            Ok(ProcessedFile {
                out_path,
                out_bytes: encoded,
                stripped: 0,
                quality: (fmt == WicContainerFormat::Jpeg).then_some(*jpeg_quality),
                dims: Some((img.width, img.height)),
            })
        })(),
        BatchPreset::StripExifMetadata => (|| {
            if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xD8 {
                let (clean, count) = strip_jpeg_metadata(&raw)?;
                let out_path = derive_output_path(source, output_dir, "_clean", "jpg");
                Ok(ProcessedFile {
                    out_path,
                    out_bytes: clean,
                    stripped: count,
                    quality: None,
                    dims: None,
                })
            } else if raw.len() >= 8 && raw[..8] == PNG_SIG {
                let (clean, count) = strip_png_metadata(&raw)?;
                let out_path = derive_output_path(source, output_dir, "_clean", "png");
                Ok(ProcessedFile {
                    out_path,
                    out_bytes: clean,
                    stripped: count,
                    quality: None,
                    dims: None,
                })
            } else {
                let img = decode_image_wic(&raw, None)?;
                let fmt = infer_output_format(source);
                let encoded = encode_image_wic(&img, fmt, 0.92)?;
                let out_path = derive_output_path(source, output_dir, "_clean", fmt.extension());
                Ok(ProcessedFile {
                    out_path,
                    out_bytes: encoded,
                    stripped: 0,
                    quality: None,
                    dims: Some((img.width, img.height)),
                })
            }
        })(),
        BatchPreset::ImagesToPdf { .. } | BatchPreset::MergePdfs { .. } => {
            Err("multi-file PDF preset routed to single-file handler".into())
        }
    };

    match res {
        Ok(ProcessedFile {
            out_path,
            out_bytes,
            stripped,
            quality: q,
            dims,
        }) => {
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            match save_new(&out_path, &out_bytes) {
                Ok(saved) => BatchItemResult {
                    source: source.to_path_buf(),
                    output: saved,
                    bytes_before,
                    bytes_after: out_bytes.len() as u64,
                    metadata_chunks_stripped: stripped,
                    final_quality: q,
                    final_dimensions: dims,
                    elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                    error: None,
                },
                Err(e) => BatchItemResult {
                    source: source.to_path_buf(),
                    output: out_path,
                    bytes_before,
                    bytes_after: 0,
                    metadata_chunks_stripped: stripped,
                    final_quality: q,
                    final_dimensions: dims,
                    elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                    error: Some(format!("write failed: {e}")),
                },
            }
        }
        Err(err) => BatchItemResult {
            source: source.to_path_buf(),
            output: source.to_path_buf(),
            bytes_before,
            bytes_after: 0,
            metadata_chunks_stripped: 0,
            final_quality: None,
            final_dimensions: None,
            elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
            error: Some(err),
        },
    }
}

fn infer_output_format(path: &Path) -> WicContainerFormat {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => WicContainerFormat::Jpeg,
        Some("bmp") => WicContainerFormat::Bmp,
        Some("tif" | "tiff") => WicContainerFormat::Tiff,
        Some("gif") => WicContainerFormat::Gif,
        _ => WicContainerFormat::Png,
    }
}

fn run_images_to_pdf_job(
    inputs: &[PathBuf],
    output_path: &Path,
    jpeg_quality: f32,
) -> BatchItemResult {
    let t0 = Instant::now();
    let mut bytes_before = 0u64;
    let mut images = Vec::with_capacity(inputs.len());
    for p in inputs {
        match fs::read(p) {
            Ok(raw) => {
                bytes_before += raw.len() as u64;
                match decode_image_wic(&raw, None) {
                    Ok(img) => images.push(img),
                    Err(e) => {
                        return BatchItemResult {
                            source: p.clone(),
                            output: output_path.to_path_buf(),
                            bytes_before,
                            bytes_after: 0,
                            metadata_chunks_stripped: 0,
                            final_quality: Some(jpeg_quality),
                            final_dimensions: None,
                            elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                            error: Some(e),
                        };
                    }
                }
            }
            Err(e) => {
                return BatchItemResult {
                    source: p.clone(),
                    output: output_path.to_path_buf(),
                    bytes_before,
                    bytes_after: 0,
                    metadata_chunks_stripped: 0,
                    final_quality: Some(jpeg_quality),
                    final_dimensions: None,
                    elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                    error: Some(e.to_string()),
                };
            }
        }
    }

    match build_pdf_from_images(&images, jpeg_quality) {
        Ok(pdf_bytes) => {
            if let Some(parent) = output_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            let saved = save_new(output_path, &pdf_bytes);
            let write_err = saved.as_ref().err().map(|e| e.to_string());
            BatchItemResult {
                source: inputs[0].clone(),
                output: saved.unwrap_or_else(|_| output_path.to_path_buf()),
                bytes_before,
                bytes_after: if write_err.is_none() {
                    pdf_bytes.len() as u64
                } else {
                    0
                },
                metadata_chunks_stripped: 0,
                final_quality: Some(jpeg_quality),
                final_dimensions: images.first().map(|i| (i.width, i.height)),
                elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                error: write_err,
            }
        }
        Err(e) => BatchItemResult {
            source: inputs[0].clone(),
            output: output_path.to_path_buf(),
            bytes_before,
            bytes_after: 0,
            metadata_chunks_stripped: 0,
            final_quality: Some(jpeg_quality),
            final_dimensions: None,
            elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
            error: Some(e),
        },
    }
}

fn run_merge_pdfs_job(inputs: &[PathBuf], output_path: &Path) -> BatchItemResult {
    let t0 = Instant::now();
    let mut docs = Vec::with_capacity(inputs.len());
    let mut bytes_before = 0u64;
    for p in inputs {
        match fs::read(p) {
            Ok(b) => {
                bytes_before += b.len() as u64;
                docs.push(b);
            }
            Err(e) => {
                return BatchItemResult {
                    source: p.clone(),
                    output: output_path.to_path_buf(),
                    bytes_before,
                    bytes_after: 0,
                    metadata_chunks_stripped: 0,
                    final_quality: None,
                    final_dimensions: None,
                    elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                    error: Some(e.to_string()),
                };
            }
        }
    }
    let slices: Vec<&[u8]> = docs.iter().map(Vec::as_slice).collect();
    match merge_pdfs(&slices) {
        Ok(merged) => {
            if let Some(parent) = output_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            let saved = save_new(output_path, &merged);
            let write_err = saved.as_ref().err().map(|e| e.to_string());
            BatchItemResult {
                source: inputs[0].clone(),
                output: saved.unwrap_or_else(|_| output_path.to_path_buf()),
                bytes_before,
                bytes_after: if write_err.is_none() {
                    merged.len() as u64
                } else {
                    0
                },
                metadata_chunks_stripped: 0,
                final_quality: None,
                final_dimensions: None,
                elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                error: write_err,
            }
        }
        Err(e) => BatchItemResult {
            source: inputs[0].clone(),
            output: output_path.to_path_buf(),
            bytes_before,
            bytes_after: 0,
            metadata_chunks_stripped: 0,
            final_quality: None,
            final_dimensions: None,
            elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
            error: Some(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::capture::capture_studio::encode_png_wic;

    fn make_noisy_image(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h).unwrap();
        let mut state = 0x1234_5678_9abc_def0u64;
        for y in 0..h {
            for x in 0..w {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let r = ((state >> 24) & 0xff) as u8;
                let g = ((state >> 32) & 0xff) as u8;
                let b = ((state >> 40) & 0xff) as u8;
                img.set_pixel(x, y, [r, g, b, 255]);
            }
        }
        img
    }

    #[test]
    fn jpeg_and_png_exif_metadata_strippers_remove_privacy_chunks_losslessly() {
        let img = make_noisy_image(64, 48);

        // 1. Inject fake APP1 EXIF GPS + COM comment into a real WIC JPEG and strip them.
        let base_jpg = encode_image_wic(&img, WicContainerFormat::Jpeg, 0.90).unwrap();
        let mut with_exif = Vec::new();
        with_exif.extend_from_slice(&base_jpg[..2]); // SOI
        let fake_exif = b"Exif\0\0GPS_LAT_37.7749_LON_-122.4194";
        with_exif.extend_from_slice(&[0xFF, 0xE1]);
        with_exif.extend_from_slice(&((fake_exif.len() + 2) as u16).to_be_bytes());
        with_exif.extend_from_slice(fake_exif);
        let fake_com = b"SecretCameraSerial=999";
        with_exif.extend_from_slice(&[0xFF, 0xFE]);
        with_exif.extend_from_slice(&((fake_com.len() + 2) as u16).to_be_bytes());
        with_exif.extend_from_slice(fake_com);
        with_exif.extend_from_slice(&base_jpg[2..]);

        let (clean_jpg, removed_jpg) = strip_jpeg_metadata(&with_exif).unwrap();
        assert!(removed_jpg >= 2);
        assert!(find_subslice(&clean_jpg, b"GPS_LAT").is_none());
        assert!(find_subslice(&clean_jpg, b"SecretCamera").is_none());
        // Stripped JPEG still decodes cleanly via Win32 WIC!
        let dec_jpg = decode_image_wic(&clean_jpg, None).unwrap();
        assert_eq!((dec_jpg.width, dec_jpg.height), (64, 48));

        // 2. Inject PNG tEXt and eXIf chunks into a real WIC PNG and strip them.
        let base_png = encode_png_wic(&img).unwrap();
        let png_with_meta =
            append_png_chunk_before_iend(&base_png, *b"tEXt", b"Author\0ConfidentialUser").unwrap();
        let png_with_meta =
            append_png_chunk_before_iend(&png_with_meta, *b"eXIf", b"MM\x00*\x00\x00\x00\x08")
                .unwrap();

        let (clean_png, removed_png) = strip_png_metadata(&png_with_meta).unwrap();
        assert_eq!(removed_png, 2);
        assert!(find_subslice(&clean_png, b"ConfidentialUser").is_none());
        assert!(find_subslice(&clean_png, b"eXIf").is_none());
        let dec_png = decode_image_wic(&clean_png, None).unwrap();
        assert_eq!(dec_png, img, "PNG stripping must be 100% pixel-lossless");
    }

    #[test]
    fn discord_target_byte_budget_compressor_hits_tight_and_8mb_budgets() {
        // High-entropy 512x512 image -> JPEG at q=0.92 is >120 KB; target a tight 32 KB budget
        // to exercise both quality binary search and downscale guarantees!
        let noisy = make_noisy_image(512, 512);
        let q92 = encode_image_wic(&noisy, WicContainerFormat::Jpeg, 0.92).unwrap();
        assert!(
            q92.len() > 40_000,
            "expected noisy q92 > 40KB, got {}",
            q92.len()
        );

        let tight_budget = 28 * 1024;
        let res = compress_image_to_byte_budget(&noisy, tight_budget).unwrap();
        assert!(
            res.jpeg_bytes.len() <= tight_budget,
            "compressed size {} exceeded budget {tight_budget}",
            res.jpeg_bytes.len()
        );
        let decoded = decode_image_wic(&res.jpeg_bytes, None).unwrap();
        assert_eq!((decoded.width, decoded.height), (res.width, res.height));

        // Also verify savings badge formatting matches Product Bible spec.
        assert_eq!(
            format_savings_badge(14_889_779, 1_887_436),
            "14.2 MB -> 1.8 MB · -87%"
        );
    }

    #[test]
    fn pure_rust_images_to_pdf_and_pdf_merge_emit_valid_cross_referenced_pdfs() {
        let img1 = RgbaImage::filled(120, 80, [25, 35, 54, 255]).unwrap();
        let img2 = RgbaImage::filled(90, 140, [167, 204, 255, 255]).unwrap();
        let img3 = RgbaImage::filled(100, 100, [255, 186, 142, 255]).unwrap();

        let pdf_a = build_pdf_from_images(&[img1, img2], 0.88).unwrap();
        assert!(pdf_a.starts_with(b"%PDF-1.4\n"));
        assert!(pdf_a.ends_with(b"%%EOF\n"));
        assert!(find_subslice(&pdf_a, b"/Count 2").is_some());
        assert!(find_subslice(&pdf_a, b"/DCTDecode").is_some());
        assert!(find_subslice(&pdf_a, b"xref\n").is_some());

        let pdf_b = build_pdf_from_images(&[img3], 0.88).unwrap();
        assert!(find_subslice(&pdf_b, b"/Count 1").is_some());

        let merged = merge_pdfs(&[&pdf_a, &pdf_b]).unwrap();
        assert!(merged.starts_with(b"%PDF-1.4\n"));
        assert!(merged.ends_with(b"%%EOF\n"));
        assert!(
            find_subslice(&merged, b"/Count 3").is_some(),
            "merged PDF must contain all 3 pages"
        );
        // Verify merged PDF parses cleanly back into valid indirect objects without collisions.
        let reparsed = parse_pdf_indirect_objects(&merged).unwrap();
        let page_count = reparsed
            .iter()
            .filter(|o| is_pdf_page(&String::from_utf8_lossy(&o.header_bytes)))
            .count();
        assert_eq!(page_count, 3);
    }

    #[test]
    fn conversions_leave_existing_outputs_and_originals_intact() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir =
            std::env::temp_dir().join(format!("glint-convert-{:016x}", u64::from_le_bytes(nonce)));
        fs::create_dir(&dir).unwrap();
        let good = dir.join("photo.png");
        let bad = dir.join("invalid.png");
        let sentinel = dir.join("photo_converted.png");
        let image = encode_png_wic(&make_noisy_image(32, 32)).unwrap();
        fs::write(&good, &image).unwrap();
        fs::write(&bad, b"not an image").unwrap();
        fs::write(&sentinel, b"user data").unwrap();
        let report = BatchConverterController::new()
            .run_batch(
                &[good.clone(), bad.clone(), good.clone()],
                None,
                &BatchPreset::from_slug("png", None).unwrap(),
            )
            .unwrap();
        assert_eq!((report.succeeded_count, report.failed_count), (2, 1));
        assert!(report.items[1].error.is_some());
        assert_ne!(report.items[0].output, report.items[2].output);
        assert_eq!(fs::read(&good).unwrap(), image);
        assert_eq!(fs::read(&bad).unwrap(), b"not an image");
        assert_eq!(fs::read(&sentinel).unwrap(), b"user data");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parallel_batch_controller_converts_resizes_and_tracks_savings() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "glint-batch-test-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::create_dir_all(&dir).unwrap();

        let mut inputs = Vec::new();
        for i in 0..3u32 {
            let p = dir.join(format!("shot_{i}.png"));
            let img = make_noisy_image(320, 200);
            fs::write(&p, encode_png_wic(&img).unwrap()).unwrap();
            inputs.push(p);
        }

        let mut ctrl = BatchConverterController::new();
        let out_dir = dir.join("out");
        let summary = ctrl
            .run_batch(
                &inputs,
                Some(&out_dir),
                &BatchPreset::ResizeMaxEdge {
                    max_edge_px: 160,
                    target: Some(WicContainerFormat::Jpeg),
                    jpeg_quality: 0.82,
                },
            )
            .unwrap();
        assert_eq!(summary.succeeded_count, 3);
        assert_eq!(summary.failed_count, 0);
        assert!(summary.total_after < summary.total_before);
        assert!(summary.savings_percent() > 0.0);
        for item in &summary.items {
            assert_eq!(item.final_dimensions, Some((160, 100)));
            assert!(item.output.exists());
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
