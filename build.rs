#[cfg(windows)]
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set"));
    let ico_path = out_dir.join("maidsync.ico");
    std::fs::write(&ico_path, make_ico_64()).expect("failed to write maidsync.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico_path.to_str().expect("valid utf-8 icon path"));
    res.compile()
        .expect("failed to compile Windows icon resource");
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn make_ico_64() -> Vec<u8> {
    const SIZE: usize = 64;
    const XOR_BYTES: usize = SIZE * SIZE * 4;
    const AND_BYTES: usize = SIZE * (SIZE / 8);
    const DIB_SIZE: u32 = (40 + XOR_BYTES + AND_BYTES) as u32;

    let mut out = Vec::with_capacity(22 + DIB_SIZE as usize);

    // ICONDIR
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: ICO
    out.extend_from_slice(&1u16.to_le_bytes()); // count: 1 image

    // ICONDIRENTRY
    out.push(SIZE as u8); // width
    out.push(SIZE as u8); // height
    out.push(0); // color count
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&DIB_SIZE.to_le_bytes()); // bytes in resource
    out.extend_from_slice(&22u32.to_le_bytes()); // image offset

    // BITMAPINFOHEADER
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(SIZE as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((SIZE * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    out.extend_from_slice(&(XOR_BYTES as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up 32-bit BGRA pixels scaled 2x from the 32x32 Maidsync tray icon design.
    for y in (0..SIZE as i32).rev() {
        for x in 0..SIZE as i32 {
            let sx = x / 2;
            let sy = y / 2;
            let dx = (sx - 15).abs();
            let dy = (sy - 15).abs();
            let in_box = dx <= 14 && dy <= 14 && !(dx >= 12 && dy >= 12);
            if !in_box {
                out.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let bar = ((9..=12).contains(&sy) && (7..=24).contains(&sx))
                || ((19..=22).contains(&sy) && (7..=24).contains(&sx))
                || ((20..=24).contains(&sx) && (7..=14).contains(&sy))
                || ((7..=11).contains(&sx) && (17..=24).contains(&sy));
            if bar {
                // #f0f8ff in BGRA
                out.extend_from_slice(&[255, 248, 240, 255]);
            } else {
                // #3b9eff in BGRA
                out.extend_from_slice(&[255, 158, 59, 255]);
            }
        }
    }

    // AND mask (zeros; alpha channel handles transparency)
    out.resize(out.len() + AND_BYTES, 0);
    out
}
