//! bench.fs.ocr – Text aus einem Bild (Bildschirmfoto, Scan).
//
// Auf macOS über Apple Vision. Das Vision-Programm ist ein kleines Swift-Werkzeug (ocr.swift), das
// beim ersten Aufruf mit `xcrun swiftc` übersetzt und im Datenordner gemerkt wird (Name trägt den
// Hash der Quelle, eine geänderte Quelle wird neu übersetzt). Eigener Prozess: kein ObjC/C im Bench.
// Anlass (12.12.2026): Fotos über die Geräte-Brücke als base64 zu holen sprengt den Kontext; meist
// reicht der Text (Antwort des KI-Helfers, Meldung, Beschriftung).

use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ToolError;
use crate::roots::RootRegistry;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const QUELLE: &str = include_str!("ocr.swift");

#[derive(Deserialize)]
struct OcrArgs {
    path: String,
    x: Option<u32>,
    y: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
}

pub fn ocr(args: Value, roots: &RootRegistry) -> Result<Value, ToolError> {
    let a: OcrArgs = serde_json::from_value(args)?;
    let abs = roots.resolve(&a.path)?;
    let ausschnitt = match (a.x, a.y, a.width, a.height) {
        (Some(x), Some(y), Some(b), Some(h)) => Some([x, y, b, h]),
        (None, None, None, None) => None,
        _ => return Err(ToolError::Msg("bench.fs.ocr: x, y, width und height nur zusammen angeben (Pixel, Ursprung oben links)".into())),
    };
    erkennen(&abs, ausschnitt)
}

#[cfg(not(target_os = "macos"))]
fn erkennen(_bild: &std::path::Path, _ausschnitt: Option<[u32; 4]>) -> Result<Value, ToolError> {
    Err(ToolError::Msg("bench.fs.ocr gibt es nur auf macOS (Apple Vision)".into()))
}

#[cfg(target_os = "macos")]
fn erkennen(bild: &std::path::Path, ausschnitt: Option<[u32; 4]>) -> Result<Value, ToolError> {
    let programm = programm()?;
    let mut cmd = std::process::Command::new(&programm);
    cmd.arg(bild);
    if let Some(r) = ausschnitt {
        cmd.args(r.map(|v| v.to_string()));
    }
    let aus = cmd.output()?;
    if !aus.status.success() {
        return Err(ToolError::Msg(format!("bench.fs.ocr: {}", String::from_utf8_lossy(&aus.stderr).trim())));
    }
    let text = String::from_utf8_lossy(&aus.stdout).trim_end().to_string();
    let zeilen: Vec<&str> = text.lines().collect();
    Ok(json!({ "path": bild.display().to_string(), "lines": zeilen, "text": text }))
}

/// Übersetztes Vision-Programm; beim ersten Aufruf (je Fassung der Quelle) mit swiftc gebaut
#[cfg(target_os = "macos")]
fn programm() -> Result<std::path::PathBuf, ToolError> {
    // FNV-1a über die Quelle: stabil über Programmläufe (anders als DefaultHasher)
    let hash = QUELLE.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    let ordner = crate::data_dir().join("werkzeuge");
    let ziel = ordner.join(format!("bench-ocr-{hash:016x}"));
    if ziel.exists() {
        return Ok(ziel);
    }
    std::fs::create_dir_all(&ordner)?;
    let quelle = ordner.join(format!("ocr-{hash:016x}.swift"));
    std::fs::write(&quelle, QUELLE)?;
    let teil = ordner.join(format!("bench-ocr-{hash:016x}.part"));
    let aus = std::process::Command::new("xcrun").args(["swiftc", "-O", "-o"]).arg(&teil).arg(&quelle).output()?;
    if !aus.status.success() {
        return Err(ToolError::Msg(format!(
            "bench.fs.ocr: Swift-Werkzeug ließ sich nicht übersetzen (Xcode-Befehlszeilenwerkzeuge?): {}",
            String::from_utf8_lossy(&aus.stderr).trim()
        )));
    }
    std::fs::rename(&teil, &ziel)?;
    Ok(ziel)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Weg durch Swift und Vision: leeres Bild ergibt leeren Text, Ausschnitt außerhalb einen Fehler
    #[test]
    fn leeres_bild_und_ausschnitt() {
        let dir = std::env::temp_dir().join(format!("bench-ocr-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bild = dir.join("weiss.png");
        image::RgbImage::from_pixel(64, 32, image::Rgb([255, 255, 255])).save(&bild).unwrap();
        let roots = crate::roots::build_root_registry(&[dir.display().to_string()]);
        let r = ocr(json!({"path": bild.display().to_string()}), &roots).unwrap();
        assert_eq!(r["text"], "", "{r}");
        let e = ocr(json!({"path": bild.display().to_string(), "x": 500, "y": 0, "width": 10, "height": 10}), &roots).unwrap_err();
        assert!(e.to_string().contains("Ausschnitt"), "{e}");
        assert!(ocr(json!({"path": bild.display().to_string(), "x": 1}), &roots).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
