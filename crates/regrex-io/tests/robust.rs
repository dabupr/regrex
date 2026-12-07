//! The readers never panic, whatever the file holds.
//!
//! Files are glued from pieces of real files (numbers with commas, dates,
//! times, currencies, quotes, missing values) by a small seeded generator,
//! so a failure is reproducible and the test needs no extra dependency.

use regrex_io::load_bytes;

/// xorshift64*, enough for test data.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % n as u64) as usize
    }
}

const CELLS: [&str; 34] = [
    "1",
    "-2.5",
    "1,5",
    "1.234,56",
    "1e308",
    "-1e-320",
    "NaN",
    "inf",
    "",
    "NA",
    "-",
    "null",
    "2024-02-29",
    "31/12/1999",
    "1970-01-01T00:00:00Z",
    "12:34",
    "25:61:99",
    "1:02:03.5",
    "€12",
    "$-3.4",
    "45%",
    "12 kg",
    "0x1F",
    "true",
    "\"a,b\"",
    "\"",
    "é",
    "\u{0}",
    "1/2",
    "L1.02",
    "  7  ",
    "99999999999999999999999",
    "0001",
    "N 40°26′46″",
];

const SEPARATORS: [&str; 6] = [",", ";", "\t", "|", " ", ",,"];

fn csv(rng: &mut Rng) -> String {
    let columns = 1 + rng.below(5);
    let rows = rng.below(30);
    let sep = SEPARATORS[rng.below(SEPARATORS.len())];
    let mut text: Vec<String> = vec![(0..columns)
        .map(|c| format!("c{c}"))
        .collect::<Vec<_>>()
        .join(sep)];
    for _ in 0..rows {
        // Ragged rows too: one cell more or less now and then.
        let n = (columns + rng.below(3)).saturating_sub(1).max(1);
        // Most columns keep one kind of cell, as in real files.
        let row: Vec<&str> = (0..n)
            .map(|c| CELLS[(c * 7 + rng.below(3)) % CELLS.len()])
            .collect();
        text.push(row.join(sep));
    }
    let end = ["\n", "\r\n", "\r"][rng.below(3)];
    text.join(end)
}

fn json(rng: &mut Rng) -> String {
    let rows: Vec<String> = (0..rng.below(20))
        .map(|_| {
            let cell = |rng: &mut Rng| match rng.below(5) {
                0 => "null".to_string(),
                1 => format!("{}", rng.below(1000) as f64 / 7.0),
                2 => format!("{:?}", CELLS[rng.below(CELLS.len())]),
                3 => "[1, 2]".to_string(),
                _ => "{\"x\": 1}".to_string(),
            };
            format!("{{\"a\": {}, \"b\": {}}}", cell(rng), cell(rng))
        })
        .collect();
    match rng.below(3) {
        0 => format!("[{}]", rows.join(",")),
        1 => rows.join("\n"),
        _ => format!("[{}", rows.join(",")),
    }
}

#[test]
fn csv_files_never_make_the_reader_panic() {
    let mut rng = Rng(7);
    for _ in 0..3000 {
        let text = csv(&mut rng);
        let _ = load_bytes("data.csv", text.as_bytes(), None);
    }
}

#[test]
fn json_files_never_make_the_reader_panic() {
    let mut rng = Rng(11);
    for _ in 0..2000 {
        let text = json(&mut rng);
        let name = if rng.below(2) == 0 {
            "data.json"
        } else {
            "data.ndjson"
        };
        let _ = load_bytes(name, text.as_bytes(), None);
    }
}

#[test]
fn bytes_that_are_no_file_never_make_a_reader_panic() {
    let mut rng = Rng(13);
    for _ in 0..500 {
        let bytes: Vec<u8> = (0..rng.below(200)).map(|_| rng.below(256) as u8).collect();
        for name in [
            "a.csv",
            "a.json",
            "a.xlsx",
            "a.parquet",
            "a.arrow",
            "a.sqlite",
        ] {
            let _ = load_bytes(name, &bytes, None);
        }
    }
}
