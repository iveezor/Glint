use super::{
    batch_convert::{BatchConverterController, BatchPreset},
    native::{self, Sheet},
    shell, studio, Completed, Control, Outcome, Work,
};
use crate::suite::continuity::{
    quick_look::{self, PreviewPayload, QuickLookSession},
    ComGuard,
};
use std::path::{Path, PathBuf};
use windows::{
    core::{w, Result as WinResult},
    Win32::{Foundation::ERROR_CANCELLED, System::Com::*, UI::Shell::*},
};

pub(super) const PRESETS: [(&str, &str); 7] = [
    ("png", "Convert images to PNG"),
    ("jpg", "Convert images to JPEG"),
    ("resize", "Fit longest side to 1920 px"),
    ("compress", "Compress for sharing · 8 MB"),
    ("strip_metadata", "Remove image metadata"),
    ("images_to_pdf", "Combine images into one PDF"),
    ("merge_pdf", "Merge PDFs"),
];

pub(super) fn show_folder(path: &Path) -> Outcome {
    let folder = path
        .parent()
        .filter(|p| p.is_dir())
        .ok_or("Output folder unavailable")?;
    if shell::launch(&folder.to_string_lossy()) {
        Ok("Opened output folder".into())
    } else {
        Err("Could not open the output folder".into())
    }
}

fn pick(multiple: bool) -> Result<Vec<PathBuf>, String> {
    let _sta = ComGuard::init_sta();
    let result = (|| unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(if multiple {
            w!("Glint · Select files to convert")
        } else {
            w!("Glint · Quick Look")
        })?;
        let mut flags = dialog.GetOptions()?
            | FOS_FILEMUSTEXIST
            | FOS_FORCEFILESYSTEM
            | FOS_NOCHANGEDIR
            | FOS_DONTADDTORECENT
            | FOS_NODEREFERENCELINKS;
        if multiple {
            flags |= FOS_ALLOWMULTISELECT;
        }
        dialog.SetOptions(flags)?;
        dialog.Show(None)?;
        let files = dialog.GetResults()?;
        let count = files.GetCount()?;
        let mut paths = Vec::new();
        for i in 0..count.min(33) {
            let p = files.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let name = p.to_string();
            CoTaskMemFree(Some(p.0.cast()));
            paths.push(PathBuf::from(name?));
        }
        WinResult::Ok(paths)
    })();
    match result {
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Err("Selection cancelled".into()),
        Err(e) => Err(e.to_string()),
        Ok(paths) if paths.len() > 32 => Err("Choose up to 32 files at once".into()),
        Ok(paths) if paths.is_empty() => Err("No files selected".into()),
        Ok(paths) => Ok(paths),
    }
}

pub(super) fn convert(key: u32, ctrl: Control) -> Work {
    let &(slug, _) = PRESETS
        .get(key.wrapping_sub(1) as usize)
        .ok_or("Unknown preset")?;
    let inputs = pick(true)?;
    if ctrl.cancelled() {
        return Err("Selection cancelled".into());
    }
    let output = inputs[0].with_file_name(if slug == "merge_pdf" {
        "Glint merged.pdf"
    } else {
        "Glint combined.pdf"
    });
    let preset = BatchPreset::from_slug(slug, Some(output)).ok_or("Unknown preset")?;
    let mut converter = BatchConverterController::new();
    converter.max_threads = converter.max_threads.min(4);
    converter
        .run_batch(&inputs, None, &preset)
        .map(Completed::Batch)
}

fn sheet(session: &QuickLookSession) -> Result<Sheet, String> {
    let doc = session.current().ok_or("Select a file to preview")?;
    let mut sheet = Sheet {
        title: format!(
            "{}   ·   {}   ·   ← → Files   ·   Esc Close",
            doc.file_name, doc.metadata_badge
        ),
        ..Default::default()
    };
    match &doc.payload {
        PreviewPayload::Image(_) if doc.size_bytes <= 128 * 1024 * 1024 => {
            match studio::decode_image_file_wic(&doc.path, Some(2048)) {
                Ok(image) => sheet.image = Some(image),
                Err(e) => {
                    sheet.body = format!("{}\n\nImage preview unavailable. {e}", doc.metadata_badge)
                }
            }
        }
        PreviewPayload::Pdf(info) => {
            let page = session.pdf_page();
            sheet.title = format!(
                "{}   ·   Page {} / {}   ·   PgUp PgDn   ·   Esc Close",
                doc.file_name,
                page + 1,
                info.page_count
            );
            sheet.image = quick_look::render_pdf_page_png_winrt(&doc.path, page, 1200)
                .and_then(|png| studio::decode_image_wic(&png, Some(2048)).ok());
            if sheet.image.is_none() {
                sheet.body = format!(
                    "{}\n\nWindows could not render this page.",
                    doc.metadata_badge
                );
            }
        }
        PreviewPayload::Archive(info) => {
            sheet.body = info
                .entries
                .iter()
                .take(500)
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        }
        PreviewPayload::Directory(info) => sheet.body = info.sample_names.join("\n"),
        PreviewPayload::Markdown { lines, .. } | PreviewPayload::Code { lines, .. } => {
            for line in lines.iter().take(500) {
                for span in &line.spans {
                    sheet.body.push_str(&span.text);
                }
                sheet.body.push('\n');
            }
        }
        PreviewPayload::Media(info) => {
            sheet.body = format!(
                "{}\n\n{}\n{}",
                doc.metadata_badge,
                info.dimensions
                    .map_or_else(String::new, |(w, h)| format!("{w} × {h} px")),
                info.sample_rate_hz
                    .map_or_else(String::new, |hz| format!("{hz} Hz"))
            )
        }
        PreviewPayload::Model3D(info) => {
            sheet.body = format!(
                "{}\n{} meshes\n{} vertices\n{} materials",
                doc.metadata_badge, info.mesh_count, info.vertex_count, info.material_count
            )
        }
        _ => {
            sheet.body = format!(
                "{}\n\n{} bytes\n\n{}",
                doc.metadata_badge,
                doc.size_bytes,
                doc.path.display()
            )
        }
    }
    Ok(sheet)
}

pub(super) fn quick_look(key: u32, input: &str, ctrl: Control) -> Work {
    let mut session = QuickLookSession::new();
    match key {
        1 => {
            session.open_from_explorer()?;
        }
        2 => {
            let path = pick(false)?.remove(0);
            session.open_file(&path).map_err(|e| e.to_string())?;
        }
        3 => {
            let path = Path::new(input);
            if !path.is_absolute() || input.starts_with(r"\\") || input.starts_with("//") {
                return Err("Enter a full local path".into());
            }
            session.open_file(path).map_err(|e| e.to_string())?;
        }
        _ => return Err("Choose a file to preview".into()),
    }
    if ctrl.cancelled() {
        return Err("Preview cancelled".into());
    }
    native::show_sheet(sheet(&session)?, ctrl, key == 1, move |key| {
        match key {
            37 | 39 => {
                session.step_neighbor(if key == 37 { -1 } else { 1 })?;
            }
            33 | 34 => {
                if session
                    .step_pdf_page(if key == 33 { -1 } else { 1 })
                    .is_none()
                {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
        sheet(&session).map(Some)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_converter_row_is_an_executable_preset() {
        for (slug, _) in PRESETS {
            assert!(BatchPreset::from_slug(slug, None).is_some());
        }
    }
}
