use std::{
    env,
    fs::{self, File},
    io::{self, Write},
};

const COUNT: usize = 10_000;
const FOLDERS: usize = 40;
const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const SIZES: [(usize, u64, u64); 5] = [
    (3_000, KIB, 4 * KIB),
    (4_755, 4 * KIB, 64 * KIB),
    (2_000, 64 * KIB, MIB),
    (220, MIB, 8 * MIB),
    (25, 8 * MIB, 40 * MIB),
];
const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz0123456789 _-가나다라마바사아자차카타파하";

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn name(&mut self, letters: &[char]) -> String {
        let length = 6 + self.next() % 20;
        (0..length)
            .map(|_| letters[(self.next() % letters.len() as u64) as usize])
            .collect::<String>()
            .trim()
            .replace(' ', "_")
    }

    fn size(&mut self, low: u64, high: u64) -> u64 {
        let part = (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        (low as f64 * (high as f64 / low as f64).powf(part)) as u64
    }
}

fn main() -> io::Result<()> {
    let root = env::args_os().nth(1).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "pool.exe <new folder>, for example test\\pool",
        )
    })?;
    let root = std::path::PathBuf::from(root);
    fs::create_dir(&root)?;
    let mut random = Random(20_261_219);
    let letters: Vec<_> = LETTERS.chars().collect();
    let mut sizes: Vec<_> = SIZES
        .iter()
        .flat_map(|&(count, low, high)| (0..count).map(move |_| (low, high)))
        .map(|(low, high)| random.size(low, high))
        .collect();
    assert_eq!(sizes.len(), COUNT);
    sizes[0] = KIB;
    sizes[COUNT - 1] = 40 * MIB;
    for last in (1..COUNT).rev() {
        sizes.swap(last, (random.next() % (last as u64 + 1)) as usize);
    }
    let mut folders = Vec::new();
    for index in 0..FOLDERS {
        let path = root.join(format!("{index:02}-{}", random.name(&letters)));
        fs::create_dir(&path)?;
        folders.push(path);
    }
    let mut data = vec![0; 40 * MIB as usize];
    for (index, size) in sizes.iter().enumerate() {
        for block in data[..*size as usize].chunks_mut(8) {
            let value = random.next().to_le_bytes();
            block.copy_from_slice(&value[..block.len()]);
        }
        let folder = &folders[(random.next() % FOLDERS as u64) as usize];
        let path = folder.join(format!("{}-{index:04}.bin", random.name(&letters)));
        File::create_new(path)?.write_all(&data[..*size as usize])?;
    }
    println!("{COUNT} files, {} bytes", sizes.iter().sum::<u64>());
    Ok(())
}
