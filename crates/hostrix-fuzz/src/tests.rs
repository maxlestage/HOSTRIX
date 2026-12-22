//! The targets run on stable Rust at each `cargo test`: on the seeds, then
//! on inputs derived from them (bytes flipped, cut, repeated, spliced), the
//! same every time (a fixed generator).

use super::*;

/// The seeds of a target (`seeds/<target>/*`).
fn seeds(target: &str) -> Vec<Vec<u8>> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("seeds")
        .join(target);
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    let seeds: Vec<Vec<u8>> = files.iter().map(|f| std::fs::read(f).unwrap()).collect();
    assert!(!seeds.is_empty(), "no seed in {}", dir.display());
    seeds
}

/// xorshift64*: the same numbers every time.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n.max(1) as u64)).unwrap_or(0)
    }
}

/// An input derived from the seeds.
fn mutate(seeds: &[Vec<u8>], numbers: &mut Numbers) -> Vec<u8> {
    let mut data = seeds[numbers.below(seeds.len())].clone();
    for _ in 0..=numbers.below(4) {
        match numbers.below(6) {
            // A byte changed.
            0 if !data.is_empty() => {
                let at = numbers.below(data.len());
                data[at] = numbers.next().to_le_bytes()[0];
            }
            // A bit flipped.
            1 if !data.is_empty() => {
                let at = numbers.below(data.len());
                data[at] ^= 1 << numbers.below(8);
            }
            // Cut short.
            2 => data.truncate(numbers.below(data.len() + 1)),
            // A piece repeated.
            3 if !data.is_empty() => {
                let from = numbers.below(data.len());
                let to = (from + numbers.below(16)).min(data.len());
                let piece = data[from..to].to_vec();
                let at = numbers.below(data.len() + 1);
                data.splice(at..at, piece);
            }
            // Spliced with another seed.
            4 => {
                let other = &seeds[numbers.below(seeds.len())];
                let at = numbers.below(other.len() + 1);
                data.extend_from_slice(&other[at..]);
            }
            // Bytes that often break parsers.
            _ => {
                let nasty: &[&[u8]] = &[
                    b"\0",
                    b"\xff\xfe",
                    b"\"",
                    b"\\",
                    b"{",
                    b"]]",
                    b"\n[",
                    b"=",
                    b"%",
                    b"\xe2\x80\xae",
                ];
                let at = numbers.below(data.len() + 1);
                data.splice(at..at, nasty[numbers.below(nasty.len())].iter().copied());
            }
        }
    }
    data
}

fn run(target: &str, rounds: usize, mut each: impl FnMut(&[u8])) {
    let seeds = seeds(target);
    for seed in &seeds {
        each(seed);
    }
    let mut numbers = Numbers(0x4855_5354_5249_5821);
    for _ in 0..rounds {
        each(&mutate(&seeds, &mut numbers));
    }
}

#[test]
fn manifests_never_panic() {
    run("manifest", 20_000, manifest);
}

#[test]
fn what_a_project_needs_is_read_without_panicking() {
    run("needs", 20_000, needs);
}

#[test]
fn protocol_frames_never_panic_nor_open_without_the_key() {
    run("protocol", 20_000, protocol);
}

#[test]
fn plugins_never_panic_nor_open_without_a_signature() {
    let mut opened = 0;
    run("plugin", 20_000, |data| opened += usize::from(plugin(data)));
    // The inputs went past the signature, to the files and the permissions.
    assert!(opened > 100, "{opened}");
}

#[test]
fn webhooks_never_panic_nor_accept_a_wrong_signature() {
    run("webhook", 20_000, webhook);
}

#[test]
fn the_api_never_fails_internally() {
    let api = Api::new();
    let mut statuses = std::collections::BTreeSet::new();
    run("api", 3_000, |data| {
        statuses.insert(api.request(data));
    });
    // The inputs went past the door: signed in, found, refused for their body.
    for expected in [200, 400, 401, 404] {
        assert!(statuses.contains(&expected), "{statuses:?}");
    }
}
