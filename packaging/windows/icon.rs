//! Original Blink Copy mark in a 32-unit square. Windows stores the icon
//! directory and each image as separate resources.
//! https://devblogs.microsoft.com/oldnewthing/20120720-00/?p=7083
//! https://learn.microsoft.com/windows/win32/menurc/resdir
use super::{dword, word};

const SIZES: [u8; 5] = [16, 24, 32, 48, 64];

fn rounded(x: f32, y: f32, r: f32) -> bool {
    let dx = (x.abs() - 7.).max(0.);
    let dy = (y.abs() - 8.).max(0.);
    dx * dx + dy * dy <= r * r
}

fn color(x: f32, y: f32) -> Option<[u8; 3]> {
    // Overlapping pages with a transparent separation and a folded corner.
    let page = |r| rounded(x - 20., y - 19., r);
    if page(4.) {
        if x - y > 16. {
            return None;
        }
        if x > 23. && y < 15. {
            return Some([127, 203, 255]);
        }
        let dy = (y - 20.).abs();
        if ((13.0..=21.).contains(&x) && dy <= 2.) || (x >= 21. && x + dy <= 28.) {
            return Some([255; 3]);
        }
        return Some([19, (164. - 3.7 * y) as u8, (255. - 1.4 * y) as u8]);
    }
    if rounded(x - 12., y - 13., 4.) && !page(5.4) {
        return Some([13, (218. - 2.7 * y) as u8, (188. + y) as u8]);
    }
    None
}

fn image(side: usize) -> Vec<u8> {
    let mask = 40 + side * side * 4;
    let stride = side.div_ceil(32) * 4;
    let mut dib = vec![0; mask + stride * side];
    dword(&mut dib, 0, 40); // BITMAPINFOHEADER
    dword(&mut dib, 4, side as u32);
    dword(&mut dib, 8, (side * 2) as u32); // combined height of color and mask
    word(&mut dib, 12, 1);
    word(&mut dib, 14, 32);
    dword(&mut dib, 20, (side * side * 4) as u32);
    for y in 0..side {
        let row = side - 1 - y;
        for x in 0..side {
            // 4x4 coverage per pixel, stored as bottom-up BGRA with straight alpha.
            let mut sum = [0u32; 3];
            let mut n = 0;
            let pos = |v| (v as f32 + 0.5) * 8. / side as f32;
            for j in 0..4 {
                for i in 0..4 {
                    if let Some(rgb) = color(pos(4 * x + i), pos(4 * y + j)) {
                        for (a, b) in sum.iter_mut().zip(rgb) {
                            *a += u32::from(b);
                        }
                        n += 1;
                    }
                }
            }
            if n == 0 {
                dib[mask + stride * row + x / 8] |= 0x80 >> (x % 8);
            } else {
                let [r, g, b] = sum.map(|s| (s / n) as u8);
                let at = 40 + (row * side + x) * 4;
                dib[at..at + 4].copy_from_slice(&[b, g, r, ((255 * n + 8) / 16) as u8]);
            }
        }
    }
    dib
}

type IconImages = Vec<(u32, Vec<u8>)>;

pub(super) fn resources() -> (IconImages, Vec<u8>) {
    let mut group = vec![0; 6 + 14 * SIZES.len()];
    word(&mut group, 2, 1);
    word(&mut group, 4, SIZES.len() as u16);
    let mut images = Vec::new();
    for (i, side) in SIZES.into_iter().enumerate() {
        let id = i as u16 + 1;
        let bytes = image(side as usize);
        let entry = &mut group[6 + i * 14..];
        entry[0] = side;
        entry[1] = side;
        word(entry, 4, 1);
        word(entry, 6, 32);
        dword(entry, 8, bytes.len() as u32);
        word(entry, 12, id);
        images.push((u32::from(id), bytes));
    }
    (images, group)
}
