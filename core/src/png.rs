//! PNG encoding for the clipboard's "PNG" format and saved captures.

/// Opaque RGBA PNG from top-down BGRA rows `stride` bytes apart.
pub fn encode_png(bgra: &[u8], width: u32, height: u32, stride: usize) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        for px in bgra[y * stride..y * stride + width as usize * 4].as_chunks::<4>().0 { rgba.extend_from_slice(&[px[2], px[1], px[0], 255]); }
    }
    let mut out = Vec::new();
    {
        let mut e = ::png::Encoder::new(&mut out, width, height);
        e.set_color(::png::ColorType::Rgba);
        e.set_depth(::png::BitDepth::Eight);
        e.set_compression(::png::Compression::Fast); // a 4K capture must not hold up the clipboard
        let mut w = e.write_header().expect("png header");
        w.write_image_data(&rgba).expect("png data");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trip() {
        // 3x2 BGRA with a 16-byte stride (4 bytes of row padding)
        let mut bgra = vec![0u8; 16 * 2];
        for (i, px) in [[1u8, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12], [13, 14, 15], [16, 17, 18]].iter().enumerate() {
            let o = (i / 3) * 16 + (i % 3) * 4;
            bgra[o..o + 4].copy_from_slice(&[px[0], px[1], px[2], 0]);
        }
        let png = encode_png(&bgra, 3, 2, 16);
        let decoder = ::png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height), (3, 2));
        assert_eq!(&out[..8], &[3, 2, 1, 255, 6, 5, 4, 255]); // RGB swapped from BGR, alpha forced opaque
        assert_eq!(&out[20..24], &[18, 17, 16, 255]);
    }
}
