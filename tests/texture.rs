//! NTX1 textures as PNG (texture.rs): BGRA and DXT1 decode to the right pixels, a damaged file is
//! refused, and the PNG reads back as the same pixels.

use nix_native::texture::{decode, to_png};

fn header(w: u32, h: u32, code: u32) -> Vec<u8> {
    let mut b = b"NTX1".to_vec();
    for v in [w, h, code, 1] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

#[test]
fn bgra_becomes_rgba() {
    let mut t = header(2, 1, 21);
    t.extend_from_slice(&[1, 2, 3, 4, 10, 20, 30, 40]); // B G R A, twice
    let (w, h, px) = decode(&t).unwrap();
    assert_eq!((w, h), (2, 1));
    assert_eq!(px, [3, 2, 1, 4, 30, 20, 10, 40]);
}

#[test]
fn a_dxt1_block_decodes_its_two_colours() {
    let mut t = header(4, 4, 0x3154_5844);
    // c0 pure red (0xF800), c1 pure blue (0x001F); c0 > c1: four opaque colours.
    t.extend_from_slice(&0xF800u16.to_le_bytes());
    t.extend_from_slice(&0x001Fu16.to_le_bytes());
    // Selectors: pixel 0 colour 0, pixel 1 colour 1, the rest colour 0.
    t.extend_from_slice(&0b0100u32.to_le_bytes());
    let (_, _, px) = decode(&t).unwrap();
    assert_eq!(&px[0..4], &[255, 0, 0, 255]);
    assert_eq!(&px[4..8], &[0, 0, 255, 255]);
}

#[test]
fn damaged_or_foreign_files_are_refused() {
    assert!(decode(b"PNG\x89 not a texture at all").is_err());
    let mut t = header(64, 64, 21);
    t.extend_from_slice(&[0; 10]);
    assert!(decode(&t).is_err(), "truncated");
    assert!(decode(&header(0, 4, 21)).is_err(), "no size");
    assert!(decode(&header(4096, 4096, 21)).is_err(), "too large");
    assert!(decode(&header(4, 4, 0x1234)).is_err(), "unknown format");
}

#[test]
fn the_png_reads_back_as_the_same_pixels() {
    let mut t = header(2, 2, 21);
    t.extend_from_slice(&[0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 0, 0, 0, 0]);
    let png = to_png(&t).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let dec = png::Decoder::new(std::io::Cursor::new(png));
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    r.next_frame(&mut buf).unwrap();
    assert_eq!(buf, [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0]);
}
