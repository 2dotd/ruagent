//! Port of `pkg/evaluation/names.go`.

use rand::Rng;

const ADJECTIVES: [&str; 20] = [
    "swift", "bright", "calm", "bold", "keen", "fair", "warm", "cool", "sharp", "clear", "quick",
    "smart", "fresh", "light", "soft", "vivid", "eager", "agile", "clever", "gentle",
];
const NOUNS: [&str; 20] = [
    "falcon", "river", "cloud", "spark", "wave", "bloom", "stone", "flame", "brook", "maple",
    "cedar", "frost", "dawn", "dusk", "peak", "grove", "reef", "mesa", "vale", "cove",
];

/// Go `GenerateRunName`: a memorable `adjective-noun-NNN` run name.
pub fn generate_run_name() -> String {
    let mut rng = rand::thread_rng();
    let adj = ADJECTIVES[rng.gen_range(0..ADJECTIVES.len())];
    let noun = NOUNS[rng.gen_range(0..NOUNS.len())];
    let num = rng.gen_range(0..1000);
    format!("{adj}-{noun}-{num:03}")
}
