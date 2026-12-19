//! Feature #10: Glint Quick Look — Instant Spacebar Native File Previewer.
//!
//! Pure native Rust + Win32/WinRT implementation:
//! - Active File Explorer & Desktop focused-item query via `IShellWindows` +
//!   `IFolderView2::GetFocusedItem` (mirroring `src/icon_flow/explorer.rs`).
//! - `<15ms` multi-format preview loader:
//!   - **Images** (fast PNG/JPEG/WebP/GIF/BMP/ICO/DDS/SVG header decoders + native WIC fallback)
//!   - **PDF** (fast structural page counter + native WinRT `Windows.Data.Pdf::PdfDocument` hook)
//!   - **Markdown & Syntax-Highlighted Code** (bounded streaming reader + zero-dependency tokenizer
//!     for Rust, JS, TS, Python, JSON, TOML, and Markdown)
//!   - **ZIP & TAR Archive Directory Inspectors** (pure-Rust ZIP Central Directory + POSIX ustar TAR)
//!   - **3D `.glb` / `.obj` & Media Metadata Parsers** (glTF 2.0 binary JSON chunk + Wavefront OBJ
//!     vertex/triangle/bounds counter + WAV/FLAC/MP4 media metadata)
//! - Neighbor folder stepping (`← / →`), 1-click quick actions (`Open`, `Copy`, `SendToPhone`),
//!   and clamped `760×520` `QuickLookModalLayout` guaranteed non-overlapping across all 9 viewports.

use crate::{
    paint::{b, Box2},
    shell,
    suite::continuity::pocket::{
        copy_files_to_win32_clipboard_hdrop, copy_text_to_win32_clipboard, format_bytes,
    },
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::Instant,
};
use windows::{
    core::{Interface, HSTRING, PWSTR},
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::{
        StorageFile,
        Streams::{DataReader, InMemoryRandomAccessStream},
    },
    Win32::{
        Foundation::{GENERIC_READ, HWND},
        Graphics::Imaging::{
            CLSID_WICImagingFactory, IWICImagingFactory, WICDecodeMetadataCacheOnDemand,
        },
        System::{
            Com::{
                CoCreateInstance, CoTaskMemFree, IServiceProvider, CLSCTX_INPROC_SERVER,
                CLSCTX_LOCAL_SERVER,
            },
            Variant::VARIANT,
        },
        UI::{
            Shell::{
                IFolderView2, IShellBrowser, IShellItem, IShellWindows, IWebBrowserApp,
                SID_STopLevelBrowser, ShellWindows, CSIDL_DESKTOP, SIGDN_FILESYSPATH, SWC_DESKTOP,
                SWFO_NEEDDISPATCH,
            },
            WindowsAndMessaging::{GetAncestor, GetClassNameW, GetForegroundWindow, GA_ROOT},
        },
    },
};

pub const MAX_TEXT_PREVIEW_BYTES: usize = 128 * 1024;
pub const MAX_TEXT_PREVIEW_LINES: usize = 400;
pub const MAX_ARCHIVE_ENTRIES: usize = 2048;
pub const MAX_OBJ_SCAN_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_GLB_JSON_BYTES: usize = 4 * 1024 * 1024;

// ============================================================================
// Preview Data Model
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    Image,
    Pdf,
    Markdown,
    Code,
    PlainText,
    ArchiveZip,
    ArchiveTar,
    Model3D,
    Media,
    Directory,
    Binary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeLanguage {
    Rust,
    JavaScript,
    TypeScript,
    Python,
    Json,
    Toml,
    Markdown,
    PlainText,
}

impl CodeLanguage {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Python => "Python",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Markdown => "Markdown",
            Self::PlainText => "Text",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" | "tsx" => Some(Self::TypeScript),
            "py" | "pyw" | "pyi" => Some(Self::Python),
            "json" | "jsonc" | "glinttheme" | "glintprofile" => Some(Self::Json),
            "toml" | "lock" => Some(Self::Toml),
            "md" | "markdown" | "mdx" => Some(Self::Markdown),
            "txt" | "log" | "csv" | "ini" | "cfg" | "env" | "yaml" | "yml" | "xml" | "html"
            | "css" | "sql" | "sh" | "ps1" | "bat" | "cmd" | "lua" | "luau" | "c" | "h" | "cpp"
            | "hpp" | "go" => Some(Self::PlainText),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntaxTokenKind {
    Plain,
    Keyword,
    TypeName,
    StringLit,
    NumberLit,
    Comment,
    Operator,
    MacroOrAttr,
    Heading,
    InlineCode,
    Key,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxSpan {
    pub kind: SyntaxTokenKind,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightedLine {
    pub line_number: usize,
    pub spans: Vec<SyntaxSpan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownHeading {
    pub level: u8,
    pub text: String,
    pub line_number: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePreviewInfo {
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: Option<u16>,
    pub has_alpha: bool,
    pub decoded_via_wic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfPreviewInfo {
    pub version: String,
    pub page_count: u32,
    pub title: Option<String>,
    pub winrt_available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntryInfo {
    pub name: String,
    pub compressed_bytes: u64,
    pub uncompressed_bytes: u64,
    pub is_dir: bool,
    pub method: String,
    pub crc32: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivePreviewInfo {
    pub format: String,
    pub total_entries: usize,
    pub total_uncompressed_bytes: u64,
    pub total_compressed_bytes: u64,
    pub entries: Vec<ArchiveEntryInfo>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model3DPreviewInfo {
    pub format: String,
    pub version: Option<String>,
    pub generator: Option<String>,
    pub mesh_count: usize,
    pub node_count: usize,
    pub material_count: usize,
    pub animation_count: usize,
    pub vertex_count: usize,
    pub face_count: usize,
    pub triangle_count: usize,
    pub bounds_min: Option<[f32; 3]>,
    pub bounds_max: Option<[f32; 3]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaPreviewInfo {
    pub container: String,
    pub duration_secs: Option<f64>,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u16>,
    pub dimensions: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryPreviewInfo {
    pub child_files: usize,
    pub child_dirs: usize,
    pub immediate_bytes: u64,
    pub sample_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "payload_kind", rename_all = "snake_case")]
pub enum PreviewPayload {
    Image(ImagePreviewInfo),
    Pdf(PdfPreviewInfo),
    Markdown {
        headings: Vec<MarkdownHeading>,
        lines: Vec<HighlightedLine>,
        word_count: usize,
        truncated: bool,
    },
    Code {
        language: CodeLanguage,
        lines: Vec<HighlightedLine>,
        line_count: usize,
        truncated: bool,
    },
    Archive(ArchivePreviewInfo),
    Model3D(Model3DPreviewInfo),
    Media(MediaPreviewInfo),
    Directory(DirectoryPreviewInfo),
    Binary {
        magic_hex: String,
        printable_ascii_ratio: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewDocument {
    pub path: PathBuf,
    pub file_name: String,
    pub extension: String,
    pub size_bytes: u64,
    pub kind: PreviewKind,
    pub metadata_badge: String,
    pub load_time_us: u64,
    pub payload: PreviewPayload,
}

// ============================================================================
// Active Explorer Focused-File Query (IShellWindows + IFolderView2)
// ============================================================================

/// Focused file discovered from an active File Explorer window or the Windows Desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplorerSelection {
    pub path: PathBuf,
    pub from_desktop: bool,
    pub neighbors: Vec<PathBuf>,
}

/// Queries the currently focused item in the foreground File Explorer window or Desktop via
/// `IShellWindows` + `IFolderView2::GetFocusedItem` (mirroring `src/icon_flow/explorer.rs`).
pub fn query_explorer_focused_file() -> Option<ExplorerSelection> {
    let _com = super::ComGuard::init_sta();
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let fg_root = {
            let root = GetAncestor(fg, GA_ROOT);
            if root.0.is_null() {
                fg
            } else {
                root
            }
        };
        let class = window_class_name(fg_root);
        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;

        if class.eq_ignore_ascii_case("Progman") || class.eq_ignore_ascii_case("WorkerW") {
            let mut hwnd = 0i32;
            let dispatch = shell_windows
                .FindWindowSW(
                    &VARIANT::from(CSIDL_DESKTOP as i32),
                    &VARIANT::default(),
                    SWC_DESKTOP,
                    &mut hwnd,
                    SWFO_NEEDDISPATCH,
                )
                .ok()?;
            let path = focused_item_from_dispatch(&dispatch)?;
            let neighbors = discover_neighbor_files(&path);
            return Some(ExplorerSelection {
                path,
                from_desktop: true,
                neighbors,
            });
        }

        let count = shell_windows.Count().ok()?;
        for idx in 0..count {
            let Ok(dispatch) = shell_windows.Item(&VARIANT::from(idx)) else {
                continue;
            };
            let matches_fg = dispatch
                .cast::<IWebBrowserApp>()
                .and_then(|wb| wb.HWND())
                .is_ok_and(|h| h.0 as usize == fg_root.0 as usize);
            if !matches_fg {
                continue;
            }
            if let Some(path) = focused_item_from_dispatch(&dispatch) {
                let neighbors = discover_neighbor_files(&path);
                return Some(ExplorerSelection {
                    path,
                    from_desktop: false,
                    neighbors,
                });
            }
        }
        None
    }
}

unsafe fn focused_item_from_dispatch(
    dispatch: &windows::Win32::System::Com::IDispatch,
) -> Option<PathBuf> {
    let service: IServiceProvider = dispatch.cast().ok()?;
    let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser).ok()?;
    let view = browser.QueryActiveShellView().ok()?;
    let folder: IFolderView2 = view.cast().ok()?;
    let focused_idx = folder.GetFocusedItem().ok()?;
    if focused_idx < 0 {
        return None;
    }
    let item: IShellItem = folder.GetItem(focused_idx).ok()?;
    let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let path_str = take_cotaskmem_pwstr(pwstr);
    if path_str.is_empty() {
        None
    } else {
        Some(PathBuf::from(path_str))
    }
}

unsafe fn take_cotaskmem_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0.cast()));
    s
}

unsafe fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = GetClassNameW(hwnd, &mut buf);
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

/// Discovers sorted sibling files inside `path`'s parent directory for `← / →` stepping.
pub fn discover_neighbor_files(path: &Path) -> Vec<PathBuf> {
    let Some(parent) = path.parent() else {
        return vec![path.to_path_buf()];
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return vec![path.to_path_buf()];
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() || p == path)
        .collect();
    files.sort_by(|a, b| {
        let an = a
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bn = b
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        an.cmp(&bn)
    });
    if !files.iter().any(|p| p == path) {
        files.push(path.to_path_buf());
    }
    files
}

// ============================================================================
// Multi-Format <15ms Preview Loader
// ============================================================================

/// Loads a rich native preview for any file or folder with bounded memory and `<15ms` latency.
pub fn load_preview(path: &Path) -> io::Result<PreviewDocument> {
    let started = Instant::now();
    let meta = fs::metadata(path)?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let extension = if meta.is_dir() {
        String::new()
    } else {
        path.extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default()
    };
    let size_bytes = if meta.is_dir() { 0 } else { meta.len() };

    let (kind, payload, type_label) = if meta.is_dir() {
        let info = inspect_directory(path)?;
        (
            PreviewKind::Directory,
            PreviewPayload::Directory(info),
            "Folder".to_owned(),
        )
    } else {
        match extension.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "dds" | "svg" | "tif"
            | "tiff" | "heic" => {
                let info = inspect_image_file(path, &extension)?;
                let label = format!("{} · {}×{}", info.format, info.width, info.height);
                (PreviewKind::Image, PreviewPayload::Image(info), label)
            }
            "pdf" => {
                let info = inspect_pdf_file(path)?;
                let label = format!("PDF {} · {} pages", info.version, info.page_count);
                (PreviewKind::Pdf, PreviewPayload::Pdf(info), label)
            }
            "zip" | "jar" | "apk" | "docx" | "xlsx" | "pptx" | "epub" | "vsix" => {
                let info = inspect_zip_file(path)?;
                let label = format!("ZIP · {} entries", info.total_entries);
                (
                    PreviewKind::ArchiveZip,
                    PreviewPayload::Archive(info),
                    label,
                )
            }
            "tar" => {
                let info = inspect_tar_file(path)?;
                let label = format!("TAR · {} entries", info.total_entries);
                (
                    PreviewKind::ArchiveTar,
                    PreviewPayload::Archive(info),
                    label,
                )
            }
            "glb" => {
                let info = inspect_glb_file(path)?;
                let label = format!("glTF Binary · {} tris", info.triangle_count);
                (PreviewKind::Model3D, PreviewPayload::Model3D(info), label)
            }
            "obj" => {
                let info = inspect_obj_file(path)?;
                let label = format!("Wavefront OBJ · {} verts", info.vertex_count);
                (PreviewKind::Model3D, PreviewPayload::Model3D(info), label)
            }
            "wav" | "flac" | "mp4" | "m4v" | "mov" | "mp3" | "ogg" | "mkv" | "webm" => {
                let info = inspect_media_file(path, &extension)?;
                let label = match info.duration_secs {
                    Some(d) => format!("{} · {:.1}s", info.container, d),
                    None => info.container.clone(),
                };
                (PreviewKind::Media, PreviewPayload::Media(info), label)
            }
            "md" | "markdown" | "mdx" => {
                let (raw, truncated) = read_bounded_utf8(path, MAX_TEXT_PREVIEW_BYTES)?;
                let headings = extract_markdown_headings(&raw);
                let word_count = raw.split_whitespace().count();
                let lines = tokenize_code(&raw, CodeLanguage::Markdown, MAX_TEXT_PREVIEW_LINES);
                (
                    PreviewKind::Markdown,
                    PreviewPayload::Markdown {
                        headings,
                        lines,
                        word_count,
                        truncated,
                    },
                    "Markdown".to_owned(),
                )
            }
            _ => {
                if let Some(lang) = CodeLanguage::from_extension(&extension) {
                    let (raw, truncated) = read_bounded_utf8(path, MAX_TEXT_PREVIEW_BYTES)?;
                    let lines = tokenize_code(&raw, lang, MAX_TEXT_PREVIEW_LINES);
                    let line_count = lines.len();
                    let kind = if lang == CodeLanguage::PlainText {
                        PreviewKind::PlainText
                    } else {
                        PreviewKind::Code
                    };
                    (
                        kind,
                        PreviewPayload::Code {
                            language: lang,
                            lines,
                            line_count,
                            truncated,
                        },
                        lang.label().to_owned(),
                    )
                } else {
                    inspect_unknown_or_binary(path)?
                }
            }
        }
    };

    let metadata_badge = if meta.is_dir() {
        type_label
    } else {
        format!("{type_label} · {}", format_bytes(size_bytes))
    };

    Ok(PreviewDocument {
        path: path.to_path_buf(),
        file_name,
        extension,
        size_bytes,
        kind,
        metadata_badge,
        load_time_us: started.elapsed().as_micros() as u64,
        payload,
    })
}

fn inspect_directory(path: &Path) -> io::Result<DirectoryPreviewInfo> {
    let mut child_files = 0usize;
    let mut child_dirs = 0usize;
    let mut immediate_bytes = 0u64;
    let mut sample_names = Vec::new();

    for entry in fs::read_dir(path)?.flatten() {
        let Ok(m) = entry.metadata() else {
            continue;
        };
        if m.is_dir() {
            child_dirs += 1;
        } else {
            child_files += 1;
            immediate_bytes = immediate_bytes.saturating_add(m.len());
        }
        if sample_names.len() < 16 {
            if let Some(name) = entry.file_name().to_str() {
                sample_names.push(name.to_owned());
            }
        }
    }
    sample_names.sort();
    Ok(DirectoryPreviewInfo {
        child_files,
        child_dirs,
        immediate_bytes,
        sample_names,
    })
}

fn inspect_unknown_or_binary(path: &Path) -> io::Result<(PreviewKind, PreviewPayload, String)> {
    let mut file = File::open(path)?;
    let mut probe = vec![0u8; 4096];
    let n = file.read(&mut probe)?;
    probe.truncate(n);
    let has_nul = probe.contains(&0);
    let printable = probe
        .iter()
        .filter(|&&b| b == b'\n' || b == b'\r' || b == b'\t' || (0x20..=0x7e).contains(&b))
        .count();
    let ratio = if probe.is_empty() {
        1.0
    } else {
        printable as f32 / probe.len() as f32
    };

    if !has_nul && ratio >= 0.85 && std::str::from_utf8(&probe).is_ok() {
        let (raw, truncated) = read_bounded_utf8(path, MAX_TEXT_PREVIEW_BYTES)?;
        let lines = tokenize_code(&raw, CodeLanguage::PlainText, MAX_TEXT_PREVIEW_LINES);
        let line_count = lines.len();
        return Ok((
            PreviewKind::PlainText,
            PreviewPayload::Code {
                language: CodeLanguage::PlainText,
                lines,
                line_count,
                truncated,
            },
            "Text".to_owned(),
        ));
    }

    let magic_hex = probe
        .iter()
        .take(16)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    Ok((
        PreviewKind::Binary,
        PreviewPayload::Binary {
            magic_hex,
            printable_ascii_ratio: ratio,
        },
        "Binary".to_owned(),
    ))
}

// ============================================================================
// Image Header Decoders + Native WIC Fallback
// ============================================================================

/// Fast header-level image dimension & format decoder with native Win32 WIC fallback.
pub fn inspect_image_file(path: &Path, ext: &str) -> io::Result<ImagePreviewInfo> {
    let mut file = File::open(path)?;
    let mut header = vec![0u8; 64 * 1024];
    let n = file.read(&mut header)?;
    header.truncate(n);

    if let Some(info) = parse_image_header(&header, ext) {
        return Ok(info);
    }
    if let Some(info) = inspect_image_via_wic(path) {
        return Ok(info);
    }
    Ok(ImagePreviewInfo {
        format: ext.to_ascii_uppercase(),
        width: 0,
        height: 0,
        bits_per_pixel: None,
        has_alpha: false,
        decoded_via_wic: false,
    })
}

/// Pure-Rust zero-allocation header parser covering PNG, JPEG, WebP, GIF, BMP, ICO, DDS, and SVG.
pub fn parse_image_header(bytes: &[u8], ext: &str) -> Option<ImagePreviewInfo> {
    // PNG: 8-byte signature + IHDR chunk
    if bytes.len() >= 26 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let bit_depth = bytes[24];
        let color_type = bytes[25];
        let (channels, has_alpha) = match color_type {
            0 => (1u16, false),
            2 => (3, false),
            3 => (1, true),
            4 => (2, true),
            6 => (4, true),
            _ => (4, false),
        };
        return Some(ImagePreviewInfo {
            format: "PNG".into(),
            width,
            height,
            bits_per_pixel: Some(u16::from(bit_depth) * channels),
            has_alpha,
            decoded_via_wic: false,
        });
    }

    // GIF87a / GIF89a
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        return Some(ImagePreviewInfo {
            format: "GIF".into(),
            width,
            height,
            bits_per_pixel: Some(8),
            has_alpha: true,
            decoded_via_wic: false,
        });
    }

    // BMP
    if bytes.len() >= 30 && &bytes[0..2] == b"BM" {
        let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let height =
            i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
        return Some(ImagePreviewInfo {
            format: "BMP".into(),
            width,
            height,
            bits_per_pixel: Some(bpp),
            has_alpha: bpp == 32,
            decoded_via_wic: false,
        });
    }

    // WebP (RIFF .... WEBP)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" && bytes.len() >= 30 {
            let flags = bytes[20];
            let width = 1
                + (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16));
            let height = 1
                + (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16));
            return Some(ImagePreviewInfo {
                format: "WebP".into(),
                width,
                height,
                bits_per_pixel: Some(if flags & 0x10 != 0 { 32 } else { 24 }),
                has_alpha: flags & 0x10 != 0,
                decoded_via_wic: false,
            });
        } else if chunk == b"VP8L" && bytes.len() >= 25 && bytes[20] == 0x2f {
            let b0 = u32::from(bytes[21]);
            let b1 = u32::from(bytes[22]);
            let b2 = u32::from(bytes[23]);
            let b3 = u32::from(bytes[24]);
            let width = 1 + (b0 | ((b1 & 0x3f) << 8));
            let height = 1 + (((b1 & 0xc0) >> 6) | (b2 << 2) | ((b3 & 0x0f) << 10));
            return Some(ImagePreviewInfo {
                format: "WebP".into(),
                width,
                height,
                bits_per_pixel: Some(32),
                has_alpha: (b3 & 0x10) != 0,
                decoded_via_wic: false,
            });
        } else if chunk == b"VP8 " && bytes.len() >= 30 {
            let width = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff);
            let height = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff);
            return Some(ImagePreviewInfo {
                format: "WebP".into(),
                width,
                height,
                bits_per_pixel: Some(24),
                has_alpha: false,
                decoded_via_wic: false,
            });
        }
    }

    // JPEG (SOI 0xFFD8 -> scan for SOF0..SOF3)
    if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        let mut i = 2usize;
        while i + 4 < bytes.len() {
            if bytes[i] != 0xff {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xff {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xd9 || marker == 0xda {
                break;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf)
                && seg_len >= 7
            {
                let precision = bytes[i + 2];
                let height = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let width = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                let comps = if seg_len >= 8 { bytes[i + 7] } else { 3 };
                return Some(ImagePreviewInfo {
                    format: "JPEG".into(),
                    width,
                    height,
                    bits_per_pixel: Some(u16::from(precision) * u16::from(comps)),
                    has_alpha: false,
                    decoded_via_wic: false,
                });
            }
            i += seg_len;
        }
    }

    // DDS (DirectDraw Surface)
    if bytes.len() >= 20 && &bytes[0..4] == b"DDS " {
        let height = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let width = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        return Some(ImagePreviewInfo {
            format: "DDS".into(),
            width,
            height,
            bits_per_pixel: Some(32),
            has_alpha: true,
            decoded_via_wic: false,
        });
    }

    // ICO
    if bytes.len() >= 22 && bytes[0..4] == [0, 0, 1, 0] {
        let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
        if count > 0 {
            let mut max_w = 0u32;
            let mut max_h = 0u32;
            for idx in 0..count.min(32) {
                let off = 6 + idx * 16;
                if off + 16 > bytes.len() {
                    break;
                }
                let w = if bytes[off] == 0 {
                    256
                } else {
                    u32::from(bytes[off])
                };
                let h = if bytes[off + 1] == 0 {
                    256
                } else {
                    u32::from(bytes[off + 1])
                };
                if w * h > max_w * max_h {
                    max_w = w;
                    max_h = h;
                }
            }
            return Some(ImagePreviewInfo {
                format: "ICO".into(),
                width: max_w,
                height: max_h,
                bits_per_pixel: Some(32),
                has_alpha: true,
                decoded_via_wic: false,
            });
        }
    }

    // SVG text viewBox / width / height
    if ext.eq_ignore_ascii_case("svg") {
        if let Ok(text) = std::str::from_utf8(bytes) {
            if text.contains("<svg") {
                let (w, h) = parse_svg_dimensions(text);
                return Some(ImagePreviewInfo {
                    format: "SVG".into(),
                    width: w,
                    height: h,
                    bits_per_pixel: None,
                    has_alpha: true,
                    decoded_via_wic: false,
                });
            }
        }
    }

    None
}

fn parse_svg_dimensions(svg: &str) -> (u32, u32) {
    if let Some(pos) = svg.find("viewBox=") {
        let rest = &svg[pos + 8..];
        let quote = rest.chars().next().unwrap_or('"');
        if let Some(inner) = rest.strip_prefix(quote) {
            if let Some(end) = inner.find(quote) {
                let nums: Vec<f32> = inner[..end]
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .filter_map(|t| t.parse::<f32>().ok())
                    .collect();
                if nums.len() == 4 {
                    return (
                        nums[2].round().max(0.0) as u32,
                        nums[3].round().max(0.0) as u32,
                    );
                }
            }
        }
    }
    (0, 0)
}

/// Native Win32 WIC decoder fallback for TIFF/HEIC/RAW/installed codecs.
pub fn inspect_image_via_wic(path: &Path) -> Option<ImagePreviewInfo> {
    let _com = super::ComGuard::init_mta();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromFilename(
                &HSTRING::from(path.as_os_str()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        frame.GetSize(&mut w, &mut h).ok()?;
        let fmt = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "WIC".to_owned());
        Some(ImagePreviewInfo {
            format: fmt,
            width: w,
            height: h,
            bits_per_pixel: Some(32),
            has_alpha: true,
            decoded_via_wic: true,
        })
    }
}

// ============================================================================
// PDF Inspector + Native WinRT Windows.Data.Pdf::PdfDocument Hook
// ============================================================================

/// Inspects a PDF file for version, page count, and title (with optional WinRT verification).
pub fn inspect_pdf_file(path: &Path) -> io::Result<PdfPreviewInfo> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 512 * 1024];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    let mut info = parse_pdf_metadata_bytes(&buf);

    // If pure-Rust header scan couldn't resolve page count (e.g. compressed object streams),
    // query native WinRT Windows.Data.Pdf::PdfDocument.
    if info.page_count == 0 {
        if let Some(count) = load_pdf_winrt_page_count(path) {
            info.page_count = count;
            info.winrt_available = true;
        }
    }
    Ok(info)
}

/// Pure-Rust fast PDF structural inspector parsing `%PDF-x.y`, `/Pages /Count N`, `/Type /Page`, and `/Title`.
pub fn parse_pdf_metadata_bytes(bytes: &[u8]) -> PdfPreviewInfo {
    let text = String::from_utf8_lossy(bytes);
    let version = if let Some(rest) = text.strip_prefix("%PDF-") {
        rest.chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect::<String>()
    } else {
        "1.x".to_owned()
    };

    // Prefer root `/Pages` `/Count N` if present, otherwise count `/Type /Page` objects.
    let mut max_count = 0u32;
    let bytes_ref = text.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("/Count") {
        let idx = pos + rel + 6;
        let slice = text[idx..].trim_start();
        let digits: String = slice.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(c) = digits.parse::<u32>() {
            if c > max_count && c <= 100_000 {
                max_count = c;
            }
        }
        pos = idx.min(bytes_ref.len());
    }

    let page_count = if max_count > 0 {
        max_count
    } else {
        count_pdf_page_objects(&text)
    };

    let title = extract_pdf_title(&text);

    PdfPreviewInfo {
        version: if version.is_empty() {
            "1.7".to_owned()
        } else {
            version
        },
        page_count,
        title,
        winrt_available: true,
    }
}

fn count_pdf_page_objects(text: &str) -> u32 {
    let mut count = 0u32;
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("/Type") {
        let idx = pos + rel + 5;
        let after = text[idx..].trim_start();
        if let Some(rest) = after.strip_prefix("/Page") {
            // Exclude `/Pages` dictionary.
            let next = rest.chars().next().unwrap_or(' ');
            if !next.is_ascii_alphabetic() {
                count = count.saturating_add(1);
            }
        }
        pos = idx;
    }
    count
}

fn extract_pdf_title(text: &str) -> Option<String> {
    let pos = text.find("/Title")?;
    let after = text[pos + 6..].trim_start();
    let inner = after.strip_prefix('(')?;
    let mut out = String::new();
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ')' {
            break;
        } else {
            out.push(ch);
            if out.len() >= 120 {
                break;
            }
        }
    }
    let trimmed = out.trim().to_owned();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn winrt_friendly_abs_path(path: &Path) -> PathBuf {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        abs
    }
}

/// Native WinRT `Windows.Data.Pdf::PdfDocument` page count query.
pub fn load_pdf_winrt_page_count(path: &Path) -> Option<u32> {
    let _com = super::ComGuard::init_mta();
    let abs = winrt_friendly_abs_path(path);
    let file_op = StorageFile::GetFileFromPathAsync(&HSTRING::from(abs.as_os_str())).ok()?;
    let storage_file = file_op.join().ok()?;
    let doc_op = PdfDocument::LoadFromFileAsync(&storage_file).ok()?;
    let doc = doc_op.join().ok()?;
    doc.PageCount().ok()
}

/// Native WinRT `Windows.Data.Pdf::PdfDocument` page renderer producing encoded PNG bytes for
/// crisp Direct2D Quick Look modal display.
pub fn render_pdf_page_png_winrt(
    path: &Path,
    page_index: u32,
    destination_width_px: u32,
) -> Option<Vec<u8>> {
    let _com = super::ComGuard::init_mta();
    let abs = winrt_friendly_abs_path(path);
    let storage_file = StorageFile::GetFileFromPathAsync(&HSTRING::from(abs.as_os_str()))
        .ok()?
        .join()
        .ok()?;
    let doc = PdfDocument::LoadFromFileAsync(&storage_file)
        .ok()?
        .join()
        .ok()?;
    let page_count = doc.PageCount().ok()?;
    if page_index >= page_count {
        return None;
    }
    let page = doc.GetPage(page_index).ok()?;
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let opts = PdfPageRenderOptions::new().ok()?;
    let _ = opts.SetDestinationWidth(destination_width_px.clamp(256, 2048));
    page.RenderWithOptionsToStreamAsync(&stream, &opts)
        .ok()?
        .join()
        .ok()?;
    let size = stream.Size().ok()? as usize;
    if size == 0 || size > 32 * 1024 * 1024 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let loaded = reader.LoadAsync(size as u32).ok()?.join().ok()? as usize;
    let mut out = vec![0u8; loaded];
    reader.ReadBytes(&mut out).ok()?;
    Some(out)
}

// ============================================================================
// Streaming Bounded Code & Markdown Highlighter
// ============================================================================

/// Reads at most `max_bytes` from a file without loading multi-gigabyte files into RAM.
pub fn read_bounded_utf8(path: &Path, max_bytes: usize) -> io::Result<(String, bool)> {
    let file = File::open(path)?;
    let total_len = file.metadata()?.len();
    let mut buf = Vec::with_capacity((total_len as usize).min(max_bytes));
    let mut limited = file.take(max_bytes as u64);
    limited.read_to_end(&mut buf)?;
    let truncated = total_len > max_bytes as u64;
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

/// Extracts `#`–`######` outline headings from Markdown text.
pub fn extract_markdown_headings(source: &str) -> Vec<MarkdownHeading> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) {
            let rest = &trimmed[hashes..];
            if rest.starts_with(' ') || rest.starts_with('\t') {
                let text = rest.trim().trim_end_matches('#').trim().to_owned();
                if !text.is_empty() {
                    out.push(MarkdownHeading {
                        level: hashes as u8,
                        text,
                        line_number: idx + 1,
                    });
                }
            }
        }
    }
    out
}

/// Lightweight zero-dependency syntax tokenizer for Rust, JS/TS, Python, JSON, TOML, and Markdown.
pub fn tokenize_code(source: &str, lang: CodeLanguage, max_lines: usize) -> Vec<HighlightedLine> {
    let mut out = Vec::new();
    let mut in_block_comment = false;

    for (idx, line) in source.lines().take(max_lines).enumerate() {
        let spans = match lang {
            CodeLanguage::Markdown => tokenize_markdown_line(line),
            CodeLanguage::Json => tokenize_json_line(line),
            CodeLanguage::Toml => tokenize_toml_line(line),
            CodeLanguage::PlainText => vec![SyntaxSpan {
                kind: SyntaxTokenKind::Plain,
                text: line.to_owned(),
            }],
            CodeLanguage::Rust
            | CodeLanguage::JavaScript
            | CodeLanguage::TypeScript
            | CodeLanguage::Python => tokenize_programming_line(line, lang, &mut in_block_comment),
        };
        out.push(HighlightedLine {
            line_number: idx + 1,
            spans,
        });
    }
    out
}

fn tokenize_markdown_line(line: &str) -> Vec<SyntaxSpan> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return vec![SyntaxSpan {
            kind: SyntaxTokenKind::Heading,
            text: line.to_owned(),
        }];
    }
    if trimmed.starts_with("```") {
        return vec![SyntaxSpan {
            kind: SyntaxTokenKind::MacroOrAttr,
            text: line.to_owned(),
        }];
    }
    let mut spans = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        if start > 0 {
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::Plain,
                text: rest[..start].to_owned(),
            });
        }
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::InlineCode,
                text: rest[start..start + 1 + end + 1].to_owned(),
            });
            rest = &after[end + 1..];
        } else {
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::Plain,
                text: rest[start..].to_owned(),
            });
            rest = "";
            break;
        }
    }
    if !rest.is_empty() || spans.is_empty() {
        spans.push(SyntaxSpan {
            kind: SyntaxTokenKind::Plain,
            text: rest.to_owned(),
        });
    }
    spans
}

fn tokenize_json_line(line: &str) -> Vec<SyntaxSpan> {
    let mut spans = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '"' {
            let start = i;
            i += 1;
            let mut escaped = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    break;
                }
            }
            let text: String = chars[start..i].iter().collect();
            let rest_trimmed = chars[i..].iter().collect::<String>();
            let kind = if rest_trimmed.trim_start().starts_with(':') {
                SyntaxTokenKind::Key
            } else {
                SyntaxTokenKind::StringLit
            };
            spans.push(SyntaxSpan { kind, text });
        } else if chars[i].is_ascii_digit()
            || (chars[i] == '-' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_digit() || matches!(chars[i], '.' | 'e' | 'E' | '+' | '-'))
            {
                i += 1;
            }
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::NumberLit,
                text: chars[start..i].iter().collect(),
            });
        } else if chars[i].is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let kind = if matches!(word.as_str(), "true" | "false" | "null") {
                SyntaxTokenKind::Keyword
            } else {
                SyntaxTokenKind::Plain
            };
            spans.push(SyntaxSpan { kind, text: word });
        } else {
            let start = i;
            i += 1;
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::Plain,
                text: chars[start..i].iter().collect(),
            });
        }
    }
    spans
}

fn tokenize_toml_line(line: &str) -> Vec<SyntaxSpan> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return vec![SyntaxSpan {
            kind: SyntaxTokenKind::Comment,
            text: line.to_owned(),
        }];
    }
    if trimmed.starts_with('[') && trimmed.trim_end().ends_with(']') {
        return vec![SyntaxSpan {
            kind: SyntaxTokenKind::Heading,
            text: line.to_owned(),
        }];
    }
    if let Some((lhs, rhs)) = line.split_once('=') {
        let mut spans = vec![
            SyntaxSpan {
                kind: SyntaxTokenKind::Key,
                text: lhs.to_owned(),
            },
            SyntaxSpan {
                kind: SyntaxTokenKind::Operator,
                text: "=".to_owned(),
            },
        ];
        let mut dummy = false;
        spans.extend(tokenize_programming_line(
            rhs,
            CodeLanguage::Python,
            &mut dummy,
        ));
        return spans;
    }
    vec![SyntaxSpan {
        kind: SyntaxTokenKind::Plain,
        text: line.to_owned(),
    }]
}

fn tokenize_programming_line(
    line: &str,
    lang: CodeLanguage,
    in_block_comment: &mut bool,
) -> Vec<SyntaxSpan> {
    let mut spans = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        if *in_block_comment {
            let start = i;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            if i + 1 < chars.len() {
                i += 2;
                *in_block_comment = false;
            } else {
                i = chars.len();
            }
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::Comment,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Line comments
        if (lang == CodeLanguage::Python && chars[i] == '#')
            || (lang != CodeLanguage::Python
                && i + 1 < chars.len()
                && chars[i] == '/'
                && chars[i + 1] == '/')
        {
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::Comment,
                text: chars[i..].iter().collect(),
            });
            break;
        }

        // Block comments (Rust / JS / TS)
        if lang != CodeLanguage::Python
            && i + 1 < chars.len()
            && chars[i] == '/'
            && chars[i + 1] == '*'
        {
            *in_block_comment = true;
            let start = i;
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            if i + 1 < chars.len() {
                i += 2;
                *in_block_comment = false;
            } else {
                i = chars.len();
            }
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::Comment,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Attributes / decorators
        if (lang == CodeLanguage::Rust
            && chars[i] == '#'
            && i + 1 < chars.len()
            && (chars[i + 1] == '[' || chars[i + 1] == '!'))
            || (lang == CodeLanguage::Python && chars[i] == '@')
        {
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::MacroOrAttr,
                text: chars[i..].iter().collect(),
            });
            break;
        }

        // String literals
        if chars[i] == '"' || (chars[i] == '\'' && lang != CodeLanguage::Rust) || chars[i] == '`' {
            let quote = chars[i];
            let start = i;
            i += 1;
            let mut escaped = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == quote {
                    break;
                }
            }
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::StringLit,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Numbers
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_hexdigit()
                    || matches!(chars[i], '.' | '_' | 'x' | 'X' | 'b' | 'o'))
            {
                i += 1;
            }
            spans.push(SyntaxSpan {
                kind: SyntaxTokenKind::NumberLit,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Identifiers, keywords, macros, and types
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if lang == CodeLanguage::Rust && i < chars.len() && chars[i] == '!' {
                i += 1;
                spans.push(SyntaxSpan {
                    kind: SyntaxTokenKind::MacroOrAttr,
                    text: format!("{word}!"),
                });
            } else if is_language_keyword(&word, lang) {
                spans.push(SyntaxSpan {
                    kind: SyntaxTokenKind::Keyword,
                    text: word,
                });
            } else if word.chars().next().is_some_and(char::is_uppercase) {
                spans.push(SyntaxSpan {
                    kind: SyntaxTokenKind::TypeName,
                    text: word,
                });
            } else {
                spans.push(SyntaxSpan {
                    kind: SyntaxTokenKind::Plain,
                    text: word,
                });
            }
            continue;
        }

        // Plain punctuation / whitespace
        let start = i;
        let is_op = matches!(
            chars[i],
            '=' | '+' | '-' | '*' | '/' | '%' | '!' | '<' | '>' | '&' | '|' | '^' | ':' | ';'
        );
        i += 1;
        spans.push(SyntaxSpan {
            kind: if is_op {
                SyntaxTokenKind::Operator
            } else {
                SyntaxTokenKind::Plain
            },
            text: chars[start..i].iter().collect(),
        });
    }
    spans
}

fn is_language_keyword(word: &str, lang: CodeLanguage) -> bool {
    match lang {
        CodeLanguage::Rust => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "use"
                | "mod"
                | "match"
                | "if"
                | "else"
                | "for"
                | "while"
                | "loop"
                | "return"
                | "async"
                | "await"
                | "unsafe"
                | "const"
                | "static"
                | "where"
                | "type"
                | "true"
                | "false"
                | "self"
                | "Self"
                | "super"
                | "crate"
                | "in"
                | "as"
                | "ref"
                | "move"
                | "break"
                | "continue"
        ),
        CodeLanguage::JavaScript | CodeLanguage::TypeScript => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "class"
                | "interface"
                | "type"
                | "export"
                | "import"
                | "from"
                | "async"
                | "await"
                | "new"
                | "try"
                | "catch"
                | "throw"
                | "true"
                | "false"
                | "null"
                | "undefined"
                | "readonly"
                | "enum"
                | "extends"
                | "implements"
        ),
        CodeLanguage::Python => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "while"
                | "in"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "async"
                | "await"
                | "lambda"
                | "yield"
                | "pass"
                | "break"
                | "continue"
                | "True"
                | "False"
                | "None"
                | "and"
                | "or"
                | "not"
                | "is"
        ),
        _ => false,
    }
}

// ============================================================================
// Pure-Rust ZIP Central Directory & TAR Archive Inspectors
// ============================================================================

/// Pure-Rust ZIP Central Directory parser listing archive entries, sizes, and CRC-32s.
pub fn inspect_zip_file(path: &Path) -> io::Result<ArchivePreviewInfo> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 22 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file too small to be a ZIP archive",
        ));
    }

    // Search tail (max 22 + 65535 comment bytes) for End of Central Directory signature 0x06054b50.
    let tail_len = file_len.min(65_557) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;

    let eocd_pos = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&pos| {
            tail[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06] && {
                let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
                pos + 22 + comment_len == tail.len()
            }
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "ZIP End of Central Directory not found",
            )
        })?;

    let total_entries = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]) as u64;

    if cd_offset + cd_size as u64 > file_len || cd_size > 16 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ZIP central directory bounds invalid",
        ));
    }

    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_size];
    file.read_exact(&mut cd)?;

    let mut entries = Vec::with_capacity(total_entries.min(MAX_ARCHIVE_ENTRIES));
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    let mut pos = 0usize;
    let mut parsed_count = 0usize;

    while pos + 46 <= cd.len() {
        if cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let method_code = u16::from_le_bytes([cd[pos + 10], cd[pos + 11]]);
        let crc32 = u32::from_le_bytes([cd[pos + 16], cd[pos + 17], cd[pos + 18], cd[pos + 19]]);
        let compressed =
            u32::from_le_bytes([cd[pos + 20], cd[pos + 21], cd[pos + 22], cd[pos + 23]]) as u64;
        let uncompressed =
            u32::from_le_bytes([cd[pos + 24], cd[pos + 25], cd[pos + 26], cd[pos + 27]]) as u64;
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;

        let name_start = pos + 46;
        let name_end = name_start + name_len;
        if name_end > cd.len() {
            break;
        }
        let name = String::from_utf8_lossy(&cd[name_start..name_end]).into_owned();
        let is_dir = name.ends_with('/');
        total_uncompressed = total_uncompressed.saturating_add(uncompressed);
        total_compressed = total_compressed.saturating_add(compressed);
        parsed_count += 1;

        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntryInfo {
                name,
                compressed_bytes: compressed,
                uncompressed_bytes: uncompressed,
                is_dir,
                method: zip_method_name(method_code).to_owned(),
                crc32: Some(crc32),
            });
        }
        pos = name_end + extra_len + comment_len;
    }

    Ok(ArchivePreviewInfo {
        format: "ZIP".to_owned(),
        total_entries: parsed_count.max(total_entries),
        total_uncompressed_bytes: total_uncompressed,
        total_compressed_bytes: total_compressed,
        truncated: parsed_count > MAX_ARCHIVE_ENTRIES,
        entries,
    })
}

const fn zip_method_name(code: u16) -> &'static str {
    match code {
        0 => "Store",
        8 => "Deflate",
        9 => "Deflate64",
        12 => "BZip2",
        14 => "LZMA",
        93 => "Zstd",
        _ => "Other",
    }
}

/// Pure-Rust POSIX ustar / v7 TAR header parser skipping data payloads via `Seek`.
pub fn inspect_tar_file(path: &Path) -> io::Result<ArchivePreviewInfo> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let mut header = [0u8; 512];
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_uncompressed = 0u64;

    loop {
        let pos = file.stream_position()?;
        if pos + 512 > file_len {
            break;
        }
        file.read_exact(&mut header)?;
        // Two consecutive 512-byte zero blocks terminate a TAR stream.
        if header.iter().all(|&b| b == 0) {
            break;
        }
        if !verify_tar_checksum(&header) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid TAR header checksum",
            ));
        }

        let raw_name = parse_tar_cstr(&header[0..100]);
        let prefix = parse_tar_cstr(&header[345..500]);
        let full_name = if prefix.is_empty() {
            raw_name
        } else {
            format!("{prefix}/{raw_name}")
        };
        let size = parse_tar_size(&header[124..136])?;
        let typeflag = header[156];
        let is_dir = typeflag == b'5' || full_name.ends_with('/');
        let method = match typeflag {
            b'5' => "Directory",
            b'2' => "Symlink",
            b'1' => "Hardlink",
            _ => "Tar",
        };

        total_entries += 1;
        total_uncompressed = total_uncompressed.saturating_add(size);
        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntryInfo {
                name: full_name,
                compressed_bytes: size,
                uncompressed_bytes: size,
                is_dir,
                method: method.to_owned(),
                crc32: None,
            });
        }

        // Advance to next 512-byte boundary past payload.
        let padded = size.div_ceil(512).saturating_mul(512);
        file.seek(SeekFrom::Current(padded as i64))?;
    }

    Ok(ArchivePreviewInfo {
        format: "TAR".to_owned(),
        total_entries,
        total_uncompressed_bytes: total_uncompressed,
        total_compressed_bytes: file_len,
        truncated: total_entries > MAX_ARCHIVE_ENTRIES,
        entries,
    })
}

fn parse_tar_cstr(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_owned()
}

fn parse_tar_size(field: &[u8]) -> io::Result<u64> {
    if field.is_empty() {
        return Ok(0);
    }
    // GNU base-256 binary size (high bit set).
    if field[0] & 0x80 != 0 {
        let mut val = u64::from(field[0] & 0x7f);
        for &b in &field[1..] {
            val = (val << 8) | u64::from(b);
        }
        return Ok(val);
    }
    let s = parse_tar_cstr(field);
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s.trim(), 8)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid TAR octal size"))
}

fn verify_tar_checksum(header: &[u8; 512]) -> bool {
    let stored_str = parse_tar_cstr(&header[148..156]);
    let Ok(stored) = i64::from_str_radix(stored_str.trim(), 8) else {
        return false;
    };
    let mut unsigned_sum = 0i64;
    let mut signed_sum = 0i64;
    for (idx, &byte) in header.iter().enumerate() {
        let b = if (148..156).contains(&idx) {
            b' '
        } else {
            byte
        };
        unsigned_sum += i64::from(b);
        signed_sum += i64::from(b as i8);
    }
    stored == unsigned_sum || stored == signed_sum
}

// ============================================================================
// 3D (.glb / .obj) & Media Metadata Parsers
// ============================================================================

/// Pure-Rust glTF 2.0 binary (`.glb`) header & JSON-chunk inspector.
pub fn inspect_glb_file(path: &Path) -> io::Result<Model3DPreviewInfo> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 20];
    file.read_exact(&mut header)?;
    if &header[0..4] != b"glTF" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid GLB magic header",
        ));
    }
    let version = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let json_len = u32::from_le_bytes([header[12], header[13], header[14], header[15]]) as usize;
    let chunk_type = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
    if chunk_type != 0x4e4f_534a || json_len == 0 || json_len > MAX_GLB_JSON_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing or oversized GLB JSON chunk",
        ));
    }
    let mut json_buf = vec![0u8; json_len];
    file.read_exact(&mut json_buf)?;
    let root: serde_json::Value = serde_json::from_slice(&json_buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let accessors = root.get("accessors").and_then(|v| v.as_array());
    let accessor_count = |idx: usize| -> usize {
        accessors
            .and_then(|arr| arr.get(idx))
            .and_then(|a| a.get("count"))
            .and_then(|c| c.as_u64())
            .unwrap_or(0) as usize
    };

    let meshes = root.get("meshes").and_then(|v| v.as_array());
    let mut vertex_count = 0usize;
    let mut triangle_count = 0usize;
    let mut bounds_min: Option<[f32; 3]> = None;
    let mut bounds_max: Option<[f32; 3]> = None;

    if let Some(mesh_list) = meshes {
        for mesh in mesh_list {
            if let Some(prims) = mesh.get("primitives").and_then(|p| p.as_array()) {
                for prim in prims {
                    let pos_idx = prim
                        .get("attributes")
                        .and_then(|a| a.get("POSITION"))
                        .and_then(|v| v.as_u64())
                        .map(|v| v as usize);
                    let prim_verts = pos_idx.map(accessor_count).unwrap_or(0);
                    vertex_count = vertex_count.saturating_add(prim_verts);

                    if let Some(idx) = pos_idx {
                        if let Some(acc) = accessors.and_then(|arr| arr.get(idx)) {
                            merge_vec3_bound(acc.get("min"), &mut bounds_min, true);
                            merge_vec3_bound(acc.get("max"), &mut bounds_max, false);
                        }
                    }

                    let mode = prim.get("mode").and_then(|m| m.as_u64()).unwrap_or(4);
                    let indices_count = prim
                        .get("indices")
                        .and_then(|v| v.as_u64())
                        .map(|i| accessor_count(i as usize))
                        .unwrap_or(prim_verts);
                    let tris = match mode {
                        4 => indices_count / 3,
                        5 | 6 => indices_count.saturating_sub(2),
                        _ => 0,
                    };
                    triangle_count = triangle_count.saturating_add(tris);
                }
            }
        }
    }

    let generator = root
        .get("asset")
        .and_then(|a| a.get("generator"))
        .and_then(|g| g.as_str())
        .map(ToOwned::to_owned);
    let asset_ver = root
        .get("asset")
        .and_then(|a| a.get("version"))
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{version}.0"));

    Ok(Model3DPreviewInfo {
        format: "GLB".to_owned(),
        version: Some(asset_ver),
        generator,
        mesh_count: meshes.map_or(0, Vec::len),
        node_count: root
            .get("nodes")
            .and_then(|v| v.as_array())
            .map_or(0, Vec::len),
        material_count: root
            .get("materials")
            .and_then(|v| v.as_array())
            .map_or(0, Vec::len),
        animation_count: root
            .get("animations")
            .and_then(|v| v.as_array())
            .map_or(0, Vec::len),
        vertex_count,
        face_count: triangle_count,
        triangle_count,
        bounds_min,
        bounds_max,
    })
}

fn merge_vec3_bound(
    val: Option<&serde_json::Value>,
    target: &mut Option<[f32; 3]>,
    take_min: bool,
) {
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return;
    };
    if arr.len() < 3 {
        return;
    }
    let (Some(x), Some(y), Some(z)) = (
        arr[0].as_f64().map(|v| v as f32),
        arr[1].as_f64().map(|v| v as f32),
        arr[2].as_f64().map(|v| v as f32),
    ) else {
        return;
    };
    match target {
        None => *target = Some([x, y, z]),
        Some(cur) => {
            if take_min {
                cur[0] = cur[0].min(x);
                cur[1] = cur[1].min(y);
                cur[2] = cur[2].min(z);
            } else {
                cur[0] = cur[0].max(x);
                cur[1] = cur[1].max(y);
                cur[2] = cur[2].max(z);
            }
        }
    }
}

/// Pure-Rust Wavefront `.obj` streaming vertex/face/triangle/bounding-box inspector.
pub fn inspect_obj_file(path: &Path) -> io::Result<Model3DPreviewInfo> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file.take(MAX_OBJ_SCAN_BYTES as u64));
    let mut line = String::new();

    let mut vertex_count = 0usize;
    let mut face_count = 0usize;
    let mut triangle_count = 0usize;
    let mut groups = std::collections::HashSet::new();
    let mut materials = std::collections::HashSet::new();
    let mut bounds_min: Option<[f32; 3]> = None;
    let mut bounds_max: Option<[f32; 3]> = None;

    while reader.read_line(&mut line)? > 0 {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("v ") {
            vertex_count += 1;
            let mut coords = rest
                .split_whitespace()
                .filter_map(|t| t.parse::<f32>().ok());
            if let (Some(x), Some(y), Some(z)) = (coords.next(), coords.next(), coords.next()) {
                match (&mut bounds_min, &mut bounds_max) {
                    (Some(mn), Some(mx)) => {
                        mn[0] = mn[0].min(x);
                        mn[1] = mn[1].min(y);
                        mn[2] = mn[2].min(z);
                        mx[0] = mx[0].max(x);
                        mx[1] = mx[1].max(y);
                        mx[2] = mx[2].max(z);
                    }
                    _ => {
                        bounds_min = Some([x, y, z]);
                        bounds_max = Some([x, y, z]);
                    }
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("f ") {
            let verts = rest.split_whitespace().count();
            if verts >= 3 {
                face_count += 1;
                triangle_count += verts - 2;
            }
        } else if let Some(name) = trimmed
            .strip_prefix("o ")
            .or_else(|| trimmed.strip_prefix("g "))
        {
            let clean = name.trim();
            if !clean.is_empty() {
                groups.insert(clean.to_owned());
            }
        } else if let Some(mat) = trimmed.strip_prefix("usemtl ") {
            let clean = mat.trim();
            if !clean.is_empty() {
                materials.insert(clean.to_owned());
            }
        }
        line.clear();
    }

    Ok(Model3DPreviewInfo {
        format: "OBJ".to_owned(),
        version: None,
        generator: None,
        mesh_count: groups.len().max(usize::from(face_count > 0)),
        node_count: groups.len(),
        material_count: materials.len(),
        animation_count: 0,
        vertex_count,
        face_count,
        triangle_count,
        bounds_min,
        bounds_max,
    })
}

/// Fast container metadata reader for WAV, FLAC, and MP4/MOV media files.
pub fn inspect_media_file(path: &Path, ext: &str) -> io::Result<MediaPreviewInfo> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    let n = file.read(&mut buf)?;
    buf.truncate(n);

    // WAV RIFF header
    if buf.len() >= 44 && &buf[0..4] == b"RIFF" && &buf[8..12] == b"WAVE" {
        let channels = u16::from_le_bytes([buf[22], buf[23]]);
        let sample_rate = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
        let byte_rate = u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);
        let file_len = fs::metadata(path)?.len().saturating_sub(44);
        let duration = (byte_rate > 0).then_some(file_len as f64 / f64::from(byte_rate));
        return Ok(MediaPreviewInfo {
            container: "WAV".to_owned(),
            duration_secs: duration,
            sample_rate_hz: Some(sample_rate),
            channels: Some(channels),
            dimensions: None,
        });
    }

    // FLAC STREAMINFO
    if buf.len() >= 42 && &buf[0..4] == b"fLaC" {
        let sr = (u32::from(buf[18]) << 12) | (u32::from(buf[19]) << 4) | (u32::from(buf[20]) >> 4);
        let channels = ((buf[20] >> 1) & 0x07) as u16 + 1;
        let total_samples = ((u64::from(buf[21] & 0x0f)) << 32)
            | (u64::from(buf[22]) << 24)
            | (u64::from(buf[23]) << 16)
            | (u64::from(buf[24]) << 8)
            | u64::from(buf[25]);
        let duration =
            (sr > 0 && total_samples > 0).then_some(total_samples as f64 / f64::from(sr));
        return Ok(MediaPreviewInfo {
            container: "FLAC".to_owned(),
            duration_secs: duration,
            sample_rate_hz: Some(sr),
            channels: Some(channels),
            dimensions: None,
        });
    }

    // MP4 / MOV mvhd box scan
    if buf.len() >= 12 && &buf[4..8] == b"ftyp" {
        let duration = find_mp4_mvhd_duration(&buf);
        return Ok(MediaPreviewInfo {
            container: ext.to_ascii_uppercase(),
            duration_secs: duration,
            sample_rate_hz: None,
            channels: None,
            dimensions: None,
        });
    }

    Ok(MediaPreviewInfo {
        container: ext.to_ascii_uppercase(),
        duration_secs: None,
        sample_rate_hz: None,
        channels: None,
        dimensions: None,
    })
}

fn find_mp4_mvhd_duration(bytes: &[u8]) -> Option<f64> {
    let pos = bytes.windows(4).position(|w| w == b"mvhd")?;
    let body = bytes.get(pos + 4..)?;
    if body.len() < 24 {
        return None;
    }
    let version = body[0];
    if version == 0 {
        let timescale = u32::from_be_bytes([body[12], body[13], body[14], body[15]]);
        let duration = u32::from_be_bytes([body[16], body[17], body[18], body[19]]);
        (timescale > 0).then_some(f64::from(duration) / f64::from(timescale))
    } else if version == 1 && body.len() >= 32 {
        let timescale = u32::from_be_bytes([body[20], body[21], body[22], body[23]]);
        let duration = u64::from_be_bytes([
            body[24], body[25], body[26], body[27], body[28], body[29], body[30], body[31],
        ]);
        (timescale > 0).then_some(duration as f64 / f64::from(timescale))
    } else {
        None
    }
}

// ============================================================================
// Quick Look Session & Actions (Neighbor Stepping + Open/Copy/SendToPhone)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickLookAction {
    Open,
    Copy,
    SendToPhone,
    StepPrev,
    StepNext,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum QuickLookActionResult {
    Opened {
        path: PathBuf,
        launched: bool,
    },
    Copied {
        path: PathBuf,
        copied_to_clipboard: bool,
    },
    QueuedForPhone {
        path: PathBuf,
    },
    Stepped {
        path: PathBuf,
        index: usize,
        total: usize,
    },
    Closed,
}

/// Interactive Quick Look session managing the active preview document, folder neighbors, and PDF page.
#[derive(Clone, Debug, Default)]
pub struct QuickLookSession {
    open: bool,
    current: Option<PreviewDocument>,
    neighbors: Vec<PathBuf>,
    current_index: usize,
    pdf_page: u32,
}

impl QuickLookSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open && self.current.is_some()
    }

    pub fn current(&self) -> Option<&PreviewDocument> {
        self.current.as_ref()
    }

    pub fn neighbors(&self) -> &[PathBuf] {
        &self.neighbors
    }

    pub fn current_index(&self) -> usize {
        self.current_index
    }

    pub fn pdf_page(&self) -> u32 {
        self.pdf_page
    }

    /// Opens a file preview and populates neighboring sibling files for instant `← / →` stepping.
    pub fn open_file(&mut self, path: &Path) -> io::Result<&PreviewDocument> {
        let doc = load_preview(path)?;
        let neighbors = discover_neighbor_files(path);
        let idx = neighbors.iter().position(|p| p == path).unwrap_or(0);
        self.neighbors = neighbors;
        self.current_index = idx;
        self.pdf_page = 0;
        self.open = true;
        Ok(&*self.current.insert(doc))
    }

    /// Queries the focused file in active Explorer/Desktop and opens Quick Look on it.
    pub fn open_from_explorer(&mut self) -> Result<&PreviewDocument, String> {
        let sel = query_explorer_focused_file()
            .ok_or_else(|| "no focused file in active File Explorer or Desktop".to_owned())?;
        let doc = load_preview(&sel.path).map_err(|e| e.to_string())?;
        let idx = sel
            .neighbors
            .iter()
            .position(|p| p == &sel.path)
            .unwrap_or(0);
        self.neighbors = sel.neighbors;
        self.current_index = idx;
        self.pdf_page = 0;
        self.open = true;
        Ok(&*self.current.insert(doc))
    }

    /// Steps to the next (`delta = +1`) or previous (`delta = -1`) neighboring file in the folder.
    pub fn step_neighbor(&mut self, delta: isize) -> Result<&PreviewDocument, String> {
        if self.neighbors.is_empty() {
            return Err("no neighbor files available".into());
        }
        let len = self.neighbors.len() as isize;
        let next_idx = (self.current_index as isize + delta).rem_euclid(len) as usize;
        let next_path = self.neighbors[next_idx].clone();
        let doc = load_preview(&next_path).map_err(|e| e.to_string())?;
        self.current_index = next_idx;
        self.pdf_page = 0;
        self.open = true;
        Ok(&*self.current.insert(doc))
    }

    /// Steps PDF page index within bounds when viewing a PDF document.
    pub fn step_pdf_page(&mut self, delta: i32) -> Option<u32> {
        let page_count = match self.current.as_ref()?.payload {
            PreviewPayload::Pdf(ref info) => info.page_count.max(1),
            _ => return None,
        };
        let next = (self.pdf_page as i64 + i64::from(delta)).clamp(0, i64::from(page_count - 1));
        self.pdf_page = next as u32;
        Some(self.pdf_page)
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    /// Executes a Quick Look top-bar action (`Open`, `Copy`, `SendToPhone`, `StepPrev`, `StepNext`, `Close`).
    pub fn perform_action(
        &mut self,
        action: QuickLookAction,
        execute_win32: bool,
    ) -> Result<QuickLookActionResult, String> {
        match action {
            QuickLookAction::Close => {
                self.close();
                Ok(QuickLookActionResult::Closed)
            }
            QuickLookAction::StepNext => {
                let doc = self.step_neighbor(1)?;
                Ok(QuickLookActionResult::Stepped {
                    path: doc.path.clone(),
                    index: self.current_index,
                    total: self.neighbors.len(),
                })
            }
            QuickLookAction::StepPrev => {
                let doc = self.step_neighbor(-1)?;
                Ok(QuickLookActionResult::Stepped {
                    path: doc.path.clone(),
                    index: self.current_index,
                    total: self.neighbors.len(),
                })
            }
            QuickLookAction::Open => {
                let path = self
                    .current
                    .as_ref()
                    .map(|d| d.path.clone())
                    .ok_or_else(|| "Quick Look has no active file".to_owned())?;
                if execute_win32 {
                    shell::launch(&path.to_string_lossy());
                }
                Ok(QuickLookActionResult::Opened {
                    path,
                    launched: execute_win32,
                })
            }
            QuickLookAction::Copy => {
                let path = self
                    .current
                    .as_ref()
                    .map(|d| d.path.clone())
                    .ok_or_else(|| "Quick Look has no active file".to_owned())?;
                let copied = if execute_win32 {
                    copy_files_to_win32_clipboard_hdrop(std::slice::from_ref(&path))
                        .or_else(|_| copy_text_to_win32_clipboard(&path.to_string_lossy()))
                        .is_ok()
                } else {
                    false
                };
                Ok(QuickLookActionResult::Copied {
                    path,
                    copied_to_clipboard: copied,
                })
            }
            QuickLookAction::SendToPhone => {
                let path = self
                    .current
                    .as_ref()
                    .map(|d| d.path.clone())
                    .ok_or_else(|| "Quick Look has no active file".to_owned())?;
                Ok(QuickLookActionResult::QueuedForPhone { path })
            }
        }
    }

    pub fn layout(&self, metrics: &ResponsiveMetrics) -> QuickLookModalLayout {
        QuickLookModalLayout::compute(metrics, self.neighbors.len() > 1)
    }

    pub fn summary(&self) -> String {
        match &self.current {
            Some(doc) if self.open => {
                format!("Previewing {} ({})", doc.file_name, doc.metadata_badge)
            }
            Some(doc) => format!("Last previewed {}", doc.file_name),
            None => "Ready · Press Space in Explorer or Pocket".to_owned(),
        }
    }
}

// ============================================================================
// Clamped 760×520 Responsive QuickLookModalLayout
// ============================================================================

/// Borderless Nightfall Quick Look modal layout (`760×520` standard, clamped across all 9 viewports).
#[derive(Clone, Debug, PartialEq)]
pub struct QuickLookModalLayout {
    pub modal: Box2,
    pub top_bar: Box2,
    pub title_area: Box2,
    pub metadata_chip: Box2,
    pub action_buttons: Vec<(QuickLookAction, Box2)>,
    pub content_viewport: Box2,
    pub nav_prev_btn: Option<Box2>,
    pub nav_next_btn: Option<Box2>,
    pub footer_bar: Box2,
    pub corner_radius: f32,
}

impl QuickLookModalLayout {
    pub fn compute(metrics: &ResponsiveMetrics, has_neighbors: bool) -> Self {
        let modal = metrics.centered_overlay(metrics.quick_look_w, metrics.quick_look_h);
        let pad = 16.0;
        let top_bar_h = 46.0;
        let footer_h = 28.0;

        let inner_x = modal.x + pad;
        let inner_w = (modal.w - pad * 2.0).max(120.0);

        let top_bar = b(inner_x, modal.y + pad, inner_w, top_bar_h);

        // Top-right action buttons: Open, Copy, SendToPhone, Close.
        let actions = [
            QuickLookAction::Open,
            QuickLookAction::Copy,
            QuickLookAction::SendToPhone,
            QuickLookAction::Close,
        ];
        let btn_gap = 6.0;
        let btn_h = 30.0;
        let btn_y = top_bar.y + (top_bar.h - btn_h) * 0.5;
        let total_btn_budget = (inner_w * 0.44).clamp(136.0, 290.0);
        let close_w = 30.0;
        let primary_w = ((total_btn_budget - close_w - btn_gap * 3.0) / 3.0).max(32.0);

        let mut action_buttons = Vec::with_capacity(actions.len());
        let mut cursor_x = top_bar.x + top_bar.w;
        for &act in actions.iter().rev() {
            let w = if act == QuickLookAction::Close {
                close_w
            } else {
                primary_w
            };
            cursor_x -= w;
            action_buttons.push((act, b(cursor_x, btn_y, w, btn_h)));
            cursor_x -= btn_gap;
        }
        action_buttons.reverse();

        let left_budget = (cursor_x - top_bar.x).max(60.0);
        let chip_w = (left_budget * 0.42).clamp(48.0, 180.0);
        let title_w = (left_budget - chip_w - 8.0).max(36.0);
        let title_area = b(top_bar.x, top_bar.y, title_w, top_bar.h);
        let metadata_chip = b(
            top_bar.x + title_w + 8.0,
            top_bar.y + (top_bar.h - 24.0) * 0.5,
            chip_w.min((left_budget - title_w - 8.0).max(0.0)),
            24.0,
        );

        let footer_bar = b(
            inner_x,
            (modal.y + modal.h - pad - footer_h).max(top_bar.y + top_bar.h),
            inner_w,
            footer_h,
        );

        let content_y = top_bar.y + top_bar.h + 8.0;
        let content_h = (footer_bar.y - content_y - 8.0).max(48.0);
        let content_viewport = b(inner_x, content_y, inner_w, content_h);

        let (nav_prev_btn, nav_next_btn) = if has_neighbors {
            let nav_w = 34.0;
            let nav_h = 48.0;
            let nav_y = content_viewport.y + (content_viewport.h - nav_h) * 0.5;
            (
                Some(b(content_viewport.x + 8.0, nav_y, nav_w, nav_h)),
                Some(b(
                    (content_viewport.x + content_viewport.w - nav_w - 8.0)
                        .max(content_viewport.x + 8.0),
                    nav_y,
                    nav_w,
                    nav_h,
                )),
            )
        } else {
            (None, None)
        };

        Self {
            modal,
            top_bar,
            title_area,
            metadata_chip,
            action_buttons,
            content_viewport,
            nav_prev_btn,
            nav_next_btn,
            footer_bar,
            corner_radius: 26.0,
        }
    }
}
