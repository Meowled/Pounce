//! Windows' built-in OCR (Windows.Media.Ocr): nothing extra to install. Call off the UI thread (it blocks).

/// A recognised word and its box in image pixels.
#[derive(Clone, Debug)]
pub struct Word { pub text: String, pub rect: [f32; 4] }

#[derive(Debug, PartialEq)]
pub enum OcrError { Unavailable, Failed(String) }

/// Lines of words, boxes in `img` pixels. `Unavailable` when no OCR language is installed or the image is larger
/// than the engine allows.
pub fn read(img: &pounce_core::edit::Bgra) -> Result<Vec<Vec<Word>>, OcrError> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    let fail = |e: windows::core::Error| OcrError::Failed(e.message().to_string());
    let max = OcrEngine::MaxImageDimension().map_err(fail)?;
    let big = img.w.max(img.h);
    if big > max { return Err(OcrError::Unavailable); }
    let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() else { return Err(OcrError::Unavailable) };
    // screen text is small; Windows OCR is noticeably more accurate on 2x-upscaled input (drops fewer dots and @)
    let k = (2.0f32).min(max as f32 / big as f32);
    let scaled = pounce_core::edit::resize(img, (img.w as f32 * k) as u32, (img.h as f32 * k) as u32);
    let writer = DataWriter::new().map_err(fail)?;
    writer.WriteBytes(&scaled.px).map_err(fail)?;
    let buffer = writer.DetachBuffer().map_err(fail)?;
    let soft = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, scaled.w as i32, scaled.h as i32).map_err(fail)?;
    let result = engine.RecognizeAsync(&soft).map_err(fail)?.join().map_err(fail)?;
    let mut lines = Vec::new();
    for line in result.Lines().map_err(fail)? {
        let mut words = Vec::new();
        for w in line.Words().map_err(fail)? {
            let r = w.BoundingRect().map_err(fail)?;
            words.push(Word { text: w.Text().map_err(fail)?.to_string(), rect: [r.X / k, r.Y / k, r.Width / k, r.Height / k] });
        }
        lines.push(words);
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pounce_core::annot::{Annot, SWATCHES};
    use pounce_core::edit::Bgra;

    #[test]
    fn reads_baked_text() {
        let mut b = Bgra { px: vec![255; 900 * 120 * 4], w: 900, h: 120 };
        crate::platform::windows::bake::bake(&mut b, &Annot::Callout { at: (10.0, 20.0), text: "Contact jane.doe@example.com today".into(), color: SWATCHES[4], u: 1.0 }).unwrap();
        match read(&b) {
            Err(OcrError::Unavailable) => println!("no OCR language installed: skipped"),
            Err(e) => panic!("{e:?}"),
            Ok(lines) => {
                let words: Vec<String> = lines.iter().flatten().map(|w| w.text.clone()).collect();
                assert!(words.iter().any(|w| w.contains("jane.doe@example.com")), "{words:?}");
                let w = lines.iter().flatten().find(|w| w.text.contains("jane")).unwrap();
                assert!(w.rect[0] > 10.0 && w.rect[0] < 300.0 && w.rect[1] > 15.0 && w.rect[1] < 60.0, "box in image pixels: {:?}", w.rect);
            }
        }
    }

    #[test]
    fn too_large_is_unavailable() {
        let b = Bgra { px: vec![255; 20_001 * 2 * 4], w: 20_001, h: 2 };
        assert_eq!(read(&b).err(), Some(OcrError::Unavailable));
    }
}
