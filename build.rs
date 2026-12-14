use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let ico_path = out_dir.join("app.ico");
    let ico_bytes = generate_mic_ico();
    fs::write(&ico_path, ico_bytes).expect("Failed to write app.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id(ico_path.to_str().unwrap(), "1");
    res.compile().expect("Failed to embed Windows app icon");
}

fn generate_mic_ico() -> Vec<u8> {
    const W: usize = 32;
    const H: usize = 32;

    // Render 32x32 BGRA pixels (top-down first)
    let mut pixels = [[0u8; 4]; W * H];
    for y in 0..H {
        for x in 0..W {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = fx - 16.0;
            let dy = fy - 16.0;
            let dist = (dx * dx + dy * dy).sqrt();

            let mut bgra = [0u8, 0, 0, 0];

            // Dark circular badge with subtle cyan rim
            if dist <= 15.0 {
                bgra = [30, 25, 24, 255]; // Dark slate
                if dist >= 13.7 {
                    bgra = [248, 189, 56, 255]; // Cyan ring (#38BDF8 in BGRA)
                }
            }

            // Mic capsule (rounded pill in center)
            let in_cap_rect = (12.8..=19.2).contains(&fx) && (9.5..=15.5).contains(&fy);
            let in_cap_top = ((fx - 16.0).powi(2) + (fy - 9.5).powi(2)).sqrt() <= 3.2;
            let in_cap_bot = ((fx - 16.0).powi(2) + (fy - 15.5).powi(2)).sqrt() <= 3.2;
            if in_cap_rect || in_cap_top || in_cap_bot {
                bgra = [248, 189, 56, 255]; // Cyan
            }

            // Mic U-holder arc
            let cup_dist = ((fx - 16.0).powi(2) + (fy - 15.2).powi(2)).sqrt();
            if fy >= 14.5 && (4.6..=6.2).contains(&cup_dist) {
                bgra = [245, 245, 245, 255]; // Crisp white
            }

            // Mic stem & base
            let in_stem = (15.1..=16.9).contains(&fx) && (20.8..=24.8).contains(&fy);
            let in_base = (11.5..=20.5).contains(&fx) && (24.0..=25.8).contains(&fy);
            if in_stem || in_base {
                bgra = [245, 245, 245, 255];
            }

            pixels[y * W + x] = bgra;
        }
    }

    let xor_size = (W * H * 4) as u32;
    let and_size = (H * (W / 8)) as u32;
    let image_size = 40 + xor_size + and_size;

    let mut ico = Vec::with_capacity(22 + image_size as usize);

    // ICONDIR (6 bytes)
    ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);

    // ICONDIRENTRY (16 bytes)
    ico.push(W as u8);
    ico.push(H as u8);
    ico.push(0); // color count
    ico.push(0); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
    ico.extend_from_slice(&image_size.to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // offset

    // BITMAPINFOHEADER (40 bytes)
    ico.extend_from_slice(&40u32.to_le_bytes()); // biSize
    ico.extend_from_slice(&(W as i32).to_le_bytes());
    ico.extend_from_slice(&((H * 2) as i32).to_le_bytes()); // XOR + AND height
    ico.extend_from_slice(&1u16.to_le_bytes()); // planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
    ico.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    ico.extend_from_slice(&(xor_size + and_size).to_le_bytes());
    ico.extend_from_slice(&[0u8; 16]); // ppm & colors

    // XOR mask (bottom-up rows)
    for y in (0..H).rev() {
        for x in 0..W {
            ico.extend_from_slice(&pixels[y * W + x]);
        }
    }

    // AND mask (bottom-up rows, 1 = transparent)
    for y in (0..H).rev() {
        for byte_idx in 0..(W / 8) {
            let mut b = 0u8;
            for bit in 0..8 {
                let x = byte_idx * 8 + bit;
                if pixels[y * W + x][3] == 0 {
                    b |= 1 << (7 - bit);
                }
            }
            ico.push(b);
        }
    }

    ico
}