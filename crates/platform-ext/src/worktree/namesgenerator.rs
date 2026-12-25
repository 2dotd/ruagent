//! Port of `pkg/worktree/namesgenerator/names-generator.go` (Moby v27.3.1,
//! Apache-2.0): "adjective_surname" names. The package is officially frozen;
//! the word lists are copied verbatim (minus the Go doc comments, which name
//! the people behind the surnames).
//!
//! Go draws from `math/rand`; this port draws from a small xorshift64* PRNG
//! seeded from the clock - the names are cosmetic, not security-sensitive,
//! and Go itself carries a `gosec` G404 nolint for the weak generator.

/// Go `left`: adjectives.
const LEFT: &[&str] = &[
    "admiring",
    "adoring",
    "affectionate",
    "agitated",
    "amazing",
    "angry",
    "awesome",
    "beautiful",
    "blissful",
    "bold",
    "boring",
    "brave",
    "busy",
    "charming",
    "clever",
    "compassionate",
    "competent",
    "condescending",
    "confident",
    "cool",
    "cranky",
    "crazy",
    "dazzling",
    "determined",
    "distracted",
    "dreamy",
    "eager",
    "ecstatic",
    "elastic",
    "elated",
    "elegant",
    "eloquent",
    "epic",
    "exciting",
    "fervent",
    "festive",
    "flamboyant",
    "focused",
    "friendly",
    "frosty",
    "funny",
    "gallant",
    "gifted",
    "goofy",
    "gracious",
    "great",
    "happy",
    "hardcore",
    "heuristic",
    "hopeful",
    "hungry",
    "infallible",
    "inspiring",
    "intelligent",
    "interesting",
    "jolly",
    "jovial",
    "keen",
    "kind",
    "laughing",
    "loving",
    "lucid",
    "magical",
    "modest",
    "musing",
    "mystifying",
    "naughty",
    "nervous",
    "nice",
    "nifty",
    "nostalgic",
    "objective",
    "optimistic",
    "peaceful",
    "pedantic",
    "pensive",
    "practical",
    "priceless",
    "quirky",
    "quizzical",
    "recursing",
    "relaxed",
    "reverent",
    "romantic",
    "sad",
    "serene",
    "sharp",
    "silly",
    "sleepy",
    "stoic",
    "strange",
    "stupefied",
    "suspicious",
    "sweet",
    "tender",
    "thirsty",
    "trusting",
    "unruffled",
    "upbeat",
    "vibrant",
    "vigilant",
    "vigorous",
    "wizardly",
    "wonderful",
    "xenodochial",
    "youthful",
    "zealous",
    "zen",
];

/// Go `right`: surnames.
const RIGHT: &[&str] = &[
    "agnesi",
    "albattani",
    "allen",
    "almeida",
    "antonelli",
    "archimedes",
    "ardinghelli",
    "aryabhata",
    "austin",
    "babbage",
    "banach",
    "banzai",
    "bardeen",
    "bartik",
    "bassi",
    "beaver",
    "bell",
    "benz",
    "bhabha",
    "bhaskara",
    "black",
    "blackburn",
    "blackwell",
    "bohr",
    "booth",
    "borg",
    "bose",
    "bouman",
    "boyd",
    "brahmagupta",
    "brattain",
    "brown",
    "buck",
    "burnell",
    "cannon",
    "carson",
    "cartwright",
    "carver",
    "cerf",
    "chandrasekhar",
    "chaplygin",
    "chatelet",
    "chatterjee",
    "chaum",
    "chebyshev",
    "clarke",
    "cohen",
    "colden",
    "cori",
    "cray",
    "curie",
    "curran",
    "darwin",
    "davinci",
    "dewdney",
    "dhawan",
    "diffie",
    "dijkstra",
    "dirac",
    "driscoll",
    "dubinsky",
    "easley",
    "edison",
    "einstein",
    "elbakyan",
    "elgamal",
    "elion",
    "ellis",
    "engelbart",
    "euclid",
    "euler",
    "faraday",
    "feistel",
    "fermat",
    "fermi",
    "feynman",
    "franklin",
    "gagarin",
    "galileo",
    "galois",
    "ganguly",
    "gates",
    "gauss",
    "germain",
    "goldberg",
    "goldstine",
    "goldwasser",
    "golick",
    "goodall",
    "gould",
    "greider",
    "grothendieck",
    "haibt",
    "hamilton",
    "haslett",
    "hawking",
    "heisenberg",
    "hellman",
    "hermann",
    "herschel",
    "hertz",
    "heyrovsky",
    "hodgkin",
    "hofstadter",
    "hoover",
    "hopper",
    "hugle",
    "hypatia",
    "ishizaka",
    "jackson",
    "jang",
    "jemison",
    "jennings",
    "jepsen",
    "johnson",
    "joliot",
    "jones",
    "kalam",
    "kapitsa",
    "kare",
    "keldysh",
    "keller",
    "kepler",
    "khayyam",
    "khorana",
    "kilby",
    "kirch",
    "knuth",
    "kowalevski",
    "lalande",
    "lamarr",
    "lamport",
    "leakey",
    "leavitt",
    "lederberg",
    "lehmann",
    "lewin",
    "lichterman",
    "liskov",
    "lovelace",
    "lumiere",
    "mahavira",
    "margulis",
    "matsumoto",
    "maxwell",
    "mayer",
    "mccarthy",
    "mcclintock",
    "mclaren",
    "mclean",
    "mcnulty",
    "meitner",
    "mendel",
    "mendeleev",
    "meninsky",
    "merkle",
    "mestorf",
    "mirzakhani",
    "montalcini",
    "moore",
    "morse",
    "moser",
    "murdock",
    "napier",
    "nash",
    "neumann",
    "newton",
    "nightingale",
    "nobel",
    "noether",
    "northcutt",
    "noyce",
    "panini",
    "pare",
    "pascal",
    "pasteur",
    "payne",
    "perlman",
    "pike",
    "poincare",
    "poitras",
    "proskuriakova",
    "ptolemy",
    "raman",
    "ramanujan",
    "rhodes",
    "ride",
    "ritchie",
    "robinson",
    "roentgen",
    "rosalind",
    "rubin",
    "saha",
    "sammet",
    "sanderson",
    "satoshi",
    "shamir",
    "shannon",
    "shaw",
    "shirley",
    "shockley",
    "shtern",
    "sinoussi",
    "snyder",
    "solomon",
    "spence",
    "stonebraker",
    "sutherland",
    "swanson",
    "swartz",
    "swirles",
    "taussig",
    "tesla",
    "tharp",
    "thompson",
    "torvalds",
    "tu",
    "turing",
    "varahamihira",
    "vaughan",
    "villani",
    "visvesvaraya",
    "volhard",
    "wescoff",
    "wilbur",
    "wiles",
    "williams",
    "williamson",
    "wilson",
    "wing",
    "wozniak",
    "wright",
    "wu",
    "yalow",
    "yonath",
    "zhukovsky",
];

/// xorshift64* PRNG (Marsaglia), seeded from the system clock. One draw per
/// call is enough for a cosmetic name.
fn random_usize(modulus: usize) -> usize {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x2545_F491_4F6C_DD1D);
    // xorshift64* step: x ^= x >> 12; x ^= x << 25; x ^= x >> 27; return x * const
    let mut x = nanos | 1;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    let scaled = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    (scaled % modulus as u64) as usize
}

/// Port of Go `GetRandomName`: a random name from the adjective and surname
/// lists formatted as "adjective_surname" (e.g. `focused_turing`). When
/// `retry` is positive, a random integer between 0 and 9 is appended, e.g.
/// `focused_turing3`.
///
/// Port note: the Go source re-draws when the name is `boring_wozniak`
/// ("Steve Wozniak is not boring"); this port mirrors that with a loop.
pub fn get_random_name(retry: i32) -> String {
    loop {
        let name = format!(
            "{}_{}",
            LEFT[random_usize(LEFT.len())],
            RIGHT[random_usize(RIGHT.len())]
        );
        if name != "boring_wozniak" {
            return if retry > 0 {
                format!("{name}{}", random_usize(10))
            } else {
                name
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go ships no names-generator test file; these cover the port's own seams.

    #[test]
    fn get_random_name_shape() {
        let name = get_random_name(0);
        let (adj, surname) = name.split_once('_').expect("adjective_surname");
        assert!(LEFT.contains(&adj), "{adj} not in LEFT");
        assert!(RIGHT.contains(&surname), "{surname} not in RIGHT");
        assert_ne!(name, "boring_wozniak");
    }

    #[test]
    fn get_random_name_retry_appends_digit() {
        for _ in 0..64 {
            let name = get_random_name(1);
            let (adj, rest) = name.split_once('_').expect("adjective_surname");
            let idx = rest.find(char::is_numeric).expect("numeric suffix");
            let (surname, digit) = rest.split_at(idx);
            assert!(LEFT.contains(&adj), "{adj} not in LEFT");
            assert!(RIGHT.contains(&surname), "{surname} not in RIGHT");
            assert_eq!(digit.len(), 1, "single digit expected, got {digit:?}");
            assert!(digit.starts_with(|c: char| c.is_ascii_digit()));
        }
    }

    #[test]
    fn lists_match_go_lengths() {
        assert_eq!(LEFT.len(), 108);
        assert_eq!(RIGHT.len(), 236);
    }
}

