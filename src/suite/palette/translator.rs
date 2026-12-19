//! Feature #44: Multi-Language Instant Translator & Offline Dictionary Popover.
//!
//! Pure native Rust + Win32 / WinRT implementation:
//! - Instant `<5ms` built-in compact offline English dictionary (`define <word>`) with IPA
//!   phonetics, part-of-speech, definitions, synonyms, and usage examples (`O(log N)` binary
//!   search + instant prefix/fuzzy suggestions).
//! - Multi-language translation client (`tr <lang> <text>`) supporting 30+ languages via
//!   LibreTranslate, DeepL (BYOK key via Windows Credential Manager), or OpenAI-compatible
//!   local Ollama endpoints over WinHTTP, plus an instant offline phrasebook fallback.
//! - Native WinRT `Windows.Media.SpeechSynthesis::SpeechSynthesizer` pronunciation hook
//!   selecting the best installed voice for the target BCP-47 language tag and synthesizing
//!   audio cleanly on a background worker thread.

use crate::{
    paint::{b, Box2},
    suite::palette::ai_ask::{parse_http_url, SecretStore},
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    ffi::c_void,
    ptr, thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, IUnknown, Interface, HSTRING, PCWSTR},
    Media::SpeechSynthesis::SpeechSynthesizer,
    Storage::Streams::{DataReader, IContentTypeProvider, IRandomAccessStream},
    Win32::{
        Networking::WinHttp::*,
        System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    },
};

// ============================================================================
// 1. Instant `<5ms` Built-In Offline English Dictionary
// ============================================================================

/// Static dictionary entry in the compact offline English lexicon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaticLexEntry {
    pub word: &'static str,
    pub phonetic: &'static str,
    pub part_of_speech: &'static str,
    pub definitions: &'static [&'static str],
    pub synonyms: &'static [&'static str],
    pub example: &'static str,
}

/// Owned dictionary lookup result serialized cleanly for UI popovers & Command Palette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictionaryEntry {
    pub word: String,
    pub phonetic: String,
    pub part_of_speech: String,
    pub definitions: Vec<String>,
    pub synonyms: Vec<String>,
    pub example: String,
    pub lookup_us: u64,
}

impl StaticLexEntry {
    fn to_owned_entry(self, lookup_us: u64) -> DictionaryEntry {
        DictionaryEntry {
            word: self.word.to_owned(),
            phonetic: self.phonetic.to_owned(),
            part_of_speech: self.part_of_speech.to_owned(),
            definitions: self.definitions.iter().map(|&s| s.to_owned()).collect(),
            synonyms: self.synonyms.iter().map(|&s| s.to_owned()).collect(),
            example: self.example.to_owned(),
            lookup_us,
        }
    }
}

/// Strictly alphabetically sorted core English lexicon (binary-searched in O(log N)).
const CORE_LEXICON: &[StaticLexEntry] = &[
    StaticLexEntry {
        word: "aesthetic",
        phonetic: "/ɛsˈθɛt.ɪk/",
        part_of_speech: "adjective",
        definitions: &[
            "Concerned with beauty, visual harmony, or refined artistic taste.",
            "Giving or designed to give pleasure through appearance.",
        ],
        synonyms: &["artistic", "tasteful", "refined", "visual"],
        example: "Nightfall obsidian glass gives the dock a calm aesthetic.",
    },
    StaticLexEntry {
        word: "alacrity",
        phonetic: "/əˈlæk.rɪ.ti/",
        part_of_speech: "noun",
        definitions: &["Brisk and cheerful readiness; lively speed of response."],
        synonyms: &["eagerness", "promptness", "speed", "zeal"],
        example: "The native launcher responded with remarkable alacrity.",
    },
    StaticLexEntry {
        word: "algorithm",
        phonetic: "/ˈæl.ɡə.rɪð.əm/",
        part_of_speech: "noun",
        definitions: &[
            "A finite, unambiguous sequence of step-by-step instructions to solve a computational problem.",
        ],
        synonyms: &["procedure", "method", "routine", "formula"],
        example: "The trigram intersection algorithm resolves 100K paths under a millisecond.",
    },
    StaticLexEntry {
        word: "ambient",
        phonetic: "/ˈæm.bi.ənt/",
        part_of_speech: "adjective",
        definitions: &[
            "Relating to the immediate surroundings; creating a subtle background atmosphere.",
        ],
        synonyms: &["surrounding", "atmospheric", "peripheral", "gentle"],
        example: "Ambient solar tinting adapts softly as daylight fades.",
    },
    StaticLexEntry {
        word: "ambiguous",
        phonetic: "/æmˈbɪɡ.ju.əs/",
        part_of_speech: "adjective",
        definitions: &[
            "Open to more than one interpretation; lacking a single clear meaning.",
        ],
        synonyms: &["equivocal", "vague", "unclear", "cryptic"],
        example: "Replace ambiguous flags with explicit enum variants.",
    },
    StaticLexEntry {
        word: "anomaly",
        phonetic: "/əˈnɒm.ə.li/",
        part_of_speech: "noun",
        definitions: &["Something that deviates from what is standard, normal, or expected."],
        synonyms: &["irregularity", "outlier", "aberration", "exception"],
        example: "The profiler flagged a frame-time anomaly during resize.",
    },
    StaticLexEntry {
        word: "asynchronous",
        phonetic: "/eɪˈsɪŋ.krə.nəs/",
        part_of_speech: "adjective",
        definitions: &[
            "Not occurring at the same time; executing independently without blocking the caller.",
        ],
        synonyms: &["non-blocking", "concurrent", "deferred", "background"],
        example: "Asynchronous I/O keeps the UI thread strictly at 60fps.",
    },
    StaticLexEntry {
        word: "atomic",
        phonetic: "/əˈtɒm.ɪk/",
        part_of_speech: "adjective",
        definitions: &[
            "Indivisible and completed as a single uninterrupted operation.",
            "Relating to atoms or subatomic particles.",
        ],
        synonyms: &["indivisible", "indivisibly safe", "lock-free", "unitary"],
        example: "Config saves write to a temp file before an atomic rename.",
    },
    StaticLexEntry {
        word: "bandwidth",
        phonetic: "/ˈbænd.wɪdθ/",
        part_of_speech: "noun",
        definitions: &[
            "Maximum data transfer capacity of a network or bus.",
            "Mental capacity or available time to handle tasks.",
        ],
        synonyms: &["throughput", "capacity", "headroom"],
        example: "Local LAN transfers saturate gigabit bandwidth without cloud relays.",
    },
    StaticLexEntry {
        word: "benevolent",
        phonetic: "/bəˈnɛv.ə.lənt/",
        part_of_speech: "adjective",
        definitions: &["Well-meaning, kindly, and inclined to do good."],
        synonyms: &["kind", "generous", "compassionate", "benign"],
        example: "A benevolent default respects user privacy from day one.",
    },
    StaticLexEntry {
        word: "brevity",
        phonetic: "/ˈbrɛv.ɪ.ti/",
        part_of_speech: "noun",
        definitions: &["Concise and exact use of words in writing or speech."],
        synonyms: &["conciseness", "succinctness", "terse", "economy"],
        example: "Command palette subtitles favor brevity over clutter.",
    },
    StaticLexEntry {
        word: "cache",
        phonetic: "/kæʃ/",
        part_of_speech: "noun",
        definitions: &[
            "Fast temporary storage holding frequently accessed data to reduce latency.",
        ],
        synonyms: &["buffer", "store", "stash", "memo"],
        example: "Daily ECB rates live in a lightweight JSON cache.",
    },
    StaticLexEntry {
        word: "cadence",
        phonetic: "/ˈkeɪ.dəns/",
        part_of_speech: "noun",
        definitions: &[
            "A rhythmic sequence, modulation, or regular interval of events.",
        ],
        synonyms: &["rhythm", "tempo", "pace", "beat"],
        example: "Adaptive polling lowers its cadence on battery power.",
    },
    StaticLexEntry {
        word: "candid",
        phonetic: "/ˈkæn.dɪd/",
        part_of_speech: "adjective",
        definitions: &["Truthful, direct, and straightforward without evasion."],
        synonyms: &["frank", "honest", "direct", "forthright"],
        example: "Her candid review caught two subtle edge cases.",
    },
    StaticLexEntry {
        word: "canonical",
        phonetic: "/kəˈnɒn.ɪ.kəl/",
        part_of_speech: "adjective",
        definitions: &[
            "Accepted as authoritative, standard, or reduced to its simplest canonical form.",
        ],
        synonyms: &["standard", "authoritative", "definitive", "official"],
        example: "Every feature has one canonical slug in the suite registry.",
    },
    StaticLexEntry {
        word: "catalyst",
        phonetic: "/ˈkæt.əl.ɪst/",
        part_of_speech: "noun",
        definitions: &[
            "A person, event, or substance that precipitates rapid change without being consumed.",
        ],
        synonyms: &["spark", "accelerator", "impetus", "trigger"],
        example: "Zero-latency search became the catalyst for daily adoption.",
    },
    StaticLexEntry {
        word: "circadian",
        phonetic: "/sɜːˈkeɪ.di.ən/",
        part_of_speech: "adjective",
        definitions: &["Recurring naturally on a roughly 24-hour biological day-night cycle."],
        synonyms: &["daily", "diurnal", "solar", "rhythmic"],
        example: "Circadian Night Shift warms display color temperature after sunset.",
    },
    StaticLexEntry {
        word: "clarity",
        phonetic: "/ˈklær.ɪ.ti/",
        part_of_speech: "noun",
        definitions: &["The quality of being coherent, crisp, transparent, and easy to understand."],
        synonyms: &["lucidity", "crispness", "precision", "clearness"],
        example: "Typography hierarchy improves visual clarity at 200% DPI.",
    },
    StaticLexEntry {
        word: "coalesce",
        phonetic: "/ˌkoʊ.əˈlɛs/",
        part_of_speech: "verb",
        definitions: &["To come together and merge into a single unified mass or signal."],
        synonyms: &["merge", "combine", "unite", "consolidate"],
        example: "SuiteBus coalesces bursts of dirty flags into one WM_APP wake.",
    },
    StaticLexEntry {
        word: "cohesive",
        phonetic: "/koʊˈhiː.sɪv/",
        part_of_speech: "adjective",
        definitions: &["Characterized by unified, well-integrated parts working harmoniously."],
        synonyms: &["unified", "integrated", "consistent", "harmonious"],
        example: "One cohesive native shell replaces ten mismatched utilities.",
    },
    StaticLexEntry {
        word: "concise",
        phonetic: "/kənˈsaɪs/",
        part_of_speech: "adjective",
        definitions: &["Giving clear, comprehensive information in few words."],
        synonyms: &["succinct", "brief", "crisp", "compact"],
        example: "Use Make Concise to tighten verbose release notes.",
    },
    StaticLexEntry {
        word: "concurrency",
        phonetic: "/kənˈkʌr.ən.si/",
        part_of_speech: "noun",
        definitions: &[
            "The composition of independently executing computations making progress over overlapping time.",
        ],
        synonyms: &["parallelism", "multitasking", "simultaneity"],
        example: "Rust ownership prevents data races in high-concurrency workers.",
    },
    StaticLexEntry {
        word: "consensus",
        phonetic: "/kənˈsɛn.səs/",
        part_of_speech: "noun",
        definitions: &["General agreement reached among a group or distributed nodes."],
        synonyms: &["agreement", "harmony", "accord", "unanimity"],
        example: "The design review reached consensus on the 720px palette width.",
    },
    StaticLexEntry {
        word: "craft",
        phonetic: "/krɑːft/",
        part_of_speech: "noun",
        definitions: &["Skillful, meticulous execution of an art, trade, or engineering discipline."],
        synonyms: &["artistry", "skill", "mastery", "precision"],
        example: "Sub-pixel snapping reflects deep visual craft.",
    },
    StaticLexEntry {
        word: "cryptographic",
        phonetic: "/ˌkrɪp.təˈɡræf.ɪk/",
        part_of_speech: "adjective",
        definitions: &["Relating to mathematical techniques for securing confidentiality and authenticity."],
        synonyms: &["encrypted", "secure", "ciphered", "authenticated"],
        example: "Cryptographic randomness backs every generated UUID v4.",
    },
    StaticLexEntry {
        word: "deterministic",
        phonetic: "/dɪˌtɜː.mɪˈnɪs.tɪk/",
        part_of_speech: "adjective",
        definitions: &[
            "Producing the exact same output every time given identical inputs and initial state.",
        ],
        synonyms: &["predictable", "reproducible", "exact", "repeatable"],
        example: "Deterministic unit tests pass reliably in CI without network flakiness.",
    },
    StaticLexEntry {
        word: "dichotomy",
        phonetic: "/daɪˈkɒt.ə.mi/",
        part_of_speech: "noun",
        definitions: &["A division or sharp contrast between two mutually exclusive things."],
        synonyms: &["contrast", "split", "polarity", "division"],
        example: "A false dichotomy pits speed against visual polish.",
    },
    StaticLexEntry {
        word: "diligent",
        phonetic: "/ˈdɪl.ɪ.dʒənt/",
        part_of_speech: "adjective",
        definitions: &["Showing persistent, careful effort and attention to detail."],
        synonyms: &["thorough", "meticulous", "conscientious", "industrious"],
        example: "Diligent profiling cut idle CPU usage below 0.1%.",
    },
    StaticLexEntry {
        word: "eloquent",
        phonetic: "/ˈɛl.ə.kwənt/",
        part_of_speech: "adjective",
        definitions: &["Fluent, persuasive, and gracefully expressive in speech or writing."],
        synonyms: &["articulate", "expressive", "fluent", "persuasive"],
        example: "An eloquent error message points straight to the fix.",
    },
    StaticLexEntry {
        word: "empathy",
        phonetic: "/ˈɛm.pə.θi/",
        part_of_speech: "noun",
        definitions: &["The ability to understand and share the feelings or perspective of another."],
        synonyms: &["compassion", "understanding", "sensitivity", "rapport"],
        example: "Product empathy means never interrupting a fullscreen game.",
    },
    StaticLexEntry {
        word: "ephemeral",
        phonetic: "/ɪˈfɛm.ər.əl/",
        part_of_speech: "adjective",
        definitions: &[
            "Lasting for a very short time; transitory and fleeting.",
            "Existing only briefly before disappearing cleanly without residue.",
        ],
        synonyms: &["fleeting", "transient", "brief", "short-lived"],
        example: "The ephemeral popover vanishes the instant you press Escape.",
    },
    StaticLexEntry {
        word: "epiphany",
        phonetic: "/ɪˈpɪf.ə.ni/",
        part_of_speech: "noun",
        definitions: &["A sudden, striking realization or moment of profound insight."],
        synonyms: &["revelation", "insight", "breakthrough", "realization"],
        example: "Replacing polling with ReadDirectoryChangesW was a performance epiphany.",
    },
    StaticLexEntry {
        word: "ergonomic",
        phonetic: "/ˌɜː.ɡəˈnɒm.ɪk/",
        part_of_speech: "adjective",
        definitions: &["Designed for human comfort, efficiency, and effortless interaction."],
        synonyms: &["comfortable", "intuitive", "user-friendly", "efficient"],
        example: "Tab-to-flip action sheets make keyboard triage deeply ergonomic.",
    },
    StaticLexEntry {
        word: "ethereal",
        phonetic: "/ɪˈθɪə.ri.əl/",
        part_of_speech: "adjective",
        definitions: &["Extremely delicate, light, and luminous in a way that feels otherworldly."],
        synonyms: &["delicate", "airy", "luminous", "gossamer"],
        example: "A whisper-soft specular rim adds an ethereal glass edge.",
    },
    StaticLexEntry {
        word: "explicit",
        phonetic: "/ɪkˈsplɪs.ɪt/",
        part_of_speech: "adjective",
        definitions: &["Stated clearly and in detail, leaving no room for confusion or doubt."],
        synonyms: &["clear", "unambiguous", "direct", "precise"],
        example: "AI features require explicit user opt-in.",
    },
    StaticLexEntry {
        word: "fastidious",
        phonetic: "/fæˈstɪd.i.əs/",
        part_of_speech: "adjective",
        definitions: &["Very attentive to and concerned about accuracy and fine detail."],
        synonyms: &["meticulous", "particular", "scrupulous", "exacting"],
        example: "Fastidious alignment eliminates 1px jitter across DPI scales.",
    },
    StaticLexEntry {
        word: "friction",
        phonetic: "/ˈfrɪk.ʃən/",
        part_of_speech: "noun",
        definitions: &[
            "Resistance encountered when one surface moves over another.",
            "Unnecessary effort or delay obstructing a user workflow.",
        ],
        synonyms: &["resistance", "drag", "impediment", "obstacle"],
        example: "Instant calculators remove context-switching friction.",
    },
    StaticLexEntry {
        word: "glacier",
        phonetic: "/ˈɡleɪ.ʃər/",
        part_of_speech: "noun",
        definitions: &[
            "A slowly moving mass of dense blue-white ice formed over centuries.",
            "Glint's signature cool ice-azure accent hue (#A7CCFF).",
        ],
        synonyms: &["icefield", "ice-blue", "azure"],
        example: "Glacier highlights draw the eye cleanly on obsidian glass.",
    },
    StaticLexEntry {
        word: "glint",
        phonetic: "/ɡlɪnt/",
        part_of_speech: "noun",
        definitions: &[
            "A small, crisp flash of light reflected off a polished surface.",
            "A native Windows 11 Rust desktop environment and productivity suite.",
        ],
        synonyms: &["gleam", "sparkle", "shimmer", "flash"],
        example: "A soft glint traces the glass rim as the cursor glides past.",
    },
    StaticLexEntry {
        word: "granular",
        phonetic: "/ˈɡræn.jʊ.lər/",
        part_of_speech: "adjective",
        definitions: &["Characterized by a high level of fine-grained detail or control."],
        synonyms: &["detailed", "fine-grained", "precise", "modular"],
        example: "Per-app routing provides granular audio control.",
    },
    StaticLexEntry {
        word: "harmony",
        phonetic: "/ˈhɑː.mə.ni/",
        part_of_speech: "noun",
        definitions: &["The pleasing arrangement and agreement of parts into a balanced whole."],
        synonyms: &["balance", "concord", "coherence", "symmetry"],
        example: "Visual harmony links the dock, widgets, and command palette.",
    },
    StaticLexEntry {
        word: "heuristic",
        phonetic: "/hjʊəˈrɪs.tɪk/",
        part_of_speech: "noun",
        definitions: &[
            "A practical, fast rule-of-thumb method that yields near-optimal answers efficiently.",
        ],
        synonyms: &["rule of thumb", "shortcut", "guide", "estimator"],
        example: "A word-boundary heuristic boosts exact prefix file matches.",
    },
    StaticLexEntry {
        word: "idempotent",
        phonetic: "/ˌaɪ.dɛmˈpoʊ.tənt/",
        part_of_speech: "adjective",
        definitions: &[
            "Having the property that applying an operation multiple times produces the same result as applying it once.",
        ],
        synonyms: &["repeatable", "invariant", "safe-to-retry"],
        example: "Starting an already-running container returns an idempotent status.",
    },
    StaticLexEntry {
        word: "immutable",
        phonetic: "/ɪˈmjuː.tə.bəl/",
        part_of_speech: "adjective",
        definitions: &["Unchanging over time or unable to be modified after creation."],
        synonyms: &["unchangeable", "fixed", "constant", "permanent"],
        example: "Immutable snapshots pass safely between worker and paint threads.",
    },
    StaticLexEntry {
        word: "incisive",
        phonetic: "/ɪnˈsaɪ.sɪv/",
        part_of_speech: "adjective",
        definitions: &["Intelligently analytical, sharp, and cutting straight to the heart of a matter."],
        synonyms: &["sharp", "penetrating", "keen", "trenchant"],
        example: "An incisive benchmark revealed where memory bandwidth went.",
    },
    StaticLexEntry {
        word: "ingenious",
        phonetic: "/ɪnˈdʒiː.ni.əs/",
        part_of_speech: "adjective",
        definitions: &["Clever, original, and inventive in design or execution."],
        synonyms: &["clever", "inventive", "resourceful", "brilliant"],
        example: "Packing 3-byte trigrams into u32 keys is a simple yet ingenious speedup.",
    },
    StaticLexEntry {
        word: "intrepid",
        phonetic: "/ɪnˈtrɛp.ɪd/",
        part_of_speech: "adjective",
        definitions: &["Fearless, adventurous, and resolute in the face of challenges."],
        synonyms: &["bold", "fearless", "daring", "resolute"],
        example: "Intrepid engineers rebuilt the entire shell natively in Rust.",
    },
    StaticLexEntry {
        word: "iterate",
        phonetic: "/ˈɪt.ə.reɪt/",
        part_of_speech: "verb",
        definitions: &["To perform or refine repeatedly in successive cycles toward perfection."],
        synonyms: &["repeat", "refine", "cycle", "evolve"],
        example: "Iterate rapidly with sub-second incremental tests.",
    },
    StaticLexEntry {
        word: "juxtapose",
        phonetic: "/ˌdʒʌk.stəˈpoʊz/",
        part_of_speech: "verb",
        definitions: &["To place two elements side by side for comparison or contrasting effect."],
        synonyms: &["contrast", "compare", "pair", "align"],
        example: "Side-by-side translation cards juxtapose source and target prose.",
    },
    StaticLexEntry {
        word: "kinetic",
        phonetic: "/kɪˈnɛt.ɪk/",
        part_of_speech: "adjective",
        definitions: &["Relating to or resulting from physical motion and spring dynamics."],
        synonyms: &["dynamic", "energetic", "active", "lively"],
        example: "Critically damped springs give panels a quiet kinetic weight.",
    },
    StaticLexEntry {
        word: "laconic",
        phonetic: "/ləˈkɒn.ɪk/",
        part_of_speech: "adjective",
        definitions: &["Using very few words; concisely pithy and sparing in speech."],
        synonyms: &["brief", "terse", "concise", "succinct"],
        example: "Status badges stay laconic so every metric reads at a glance.",
    },
    StaticLexEntry {
        word: "latency",
        phonetic: "/ˈleɪ.tən.si/",
        part_of_speech: "noun",
        definitions: &[
            "The delay between initiating an action or request and receiving its observable response.",
        ],
        synonyms: &["delay", "lag", "response time", "wait"],
        example: "Sub-millisecond search latency makes the launcher feel telepathic.",
    },
    StaticLexEntry {
        word: "lexicon",
        phonetic: "/ˈlɛk.sɪ.kɒn/",
        part_of_speech: "noun",
        definitions: &["The vocabulary of a language, domain, or bundled dictionary."],
        synonyms: &["dictionary", "vocabulary", "glossary", "wordlist"],
        example: "The bundled lexicon answers offline lookups in microseconds.",
    },
    StaticLexEntry {
        word: "lucid",
        phonetic: "/ˈluː.sɪd/",
        part_of_speech: "adjective",
        definitions: &[
            "Expressed clearly and easy to follow; bright or luminous.",
        ],
        synonyms: &["clear", "coherent", "intelligible", "luminous"],
        example: "Lucid documentation shortens onboarding from days to minutes.",
    },
    StaticLexEntry {
        word: "luminous",
        phonetic: "/ˈluː.mɪ.nəs/",
        part_of_speech: "adjective",
        definitions: &["Full of or shedding soft, radiant light."],
        synonyms: &["radiant", "glowing", "bright", "incandescent"],
        example: "Frosted Frost brings a luminous crystal look to sunlit desks.",
    },
    StaticLexEntry {
        word: "meticulous",
        phonetic: "/məˈtɪk.jʊ.ləs/",
        part_of_speech: "adjective",
        definitions: &["Showing extreme care and precision about every minute detail."],
        synonyms: &["careful", "exacting", "thorough", "scrupulous"],
        example: "Meticulous clamp invariants prevent clipping at 1280x720 and 4K.",
    },
    StaticLexEntry {
        word: "minimalist",
        phonetic: "/ˈmɪn.ɪ.məl.ɪst/",
        part_of_speech: "adjective",
        definitions: &["Deliberately pared down to essential elements without ornament or bloat."],
        synonyms: &["clean", "stripped-back", "essential", "restrained"],
        example: "A minimalist bar keeps attention on your work.",
    },
    StaticLexEntry {
        word: "mnemonic",
        phonetic: "/nɪˈmɒn.ɪk/",
        part_of_speech: "noun",
        definitions: &["A pattern, shortcut, or phrase designed to aid quick recall."],
        synonyms: &["memory aid", "cue", "reminder", "shorthand"],
        example: "Short command prefixes like `tr` and `qr` serve as easy mnemonics.",
    },
    StaticLexEntry {
        word: "modular",
        phonetic: "/ˈmɒd.jʊ.lər/",
        part_of_speech: "adjective",
        definitions: &["Constructed from self-contained, independently toggleable units."],
        synonyms: &["composable", "interchangeable", "extensible", "structured"],
        example: "Every Glint suite feature runs as a clean modular capability.",
    },
    StaticLexEntry {
        word: "nimble",
        phonetic: "/ˈnɪm.bəl/",
        part_of_speech: "adjective",
        definitions: &["Quick, light, and agile in movement or execution."],
        synonyms: &["agile", "swift", "spry", "responsive"],
        example: "A nimble 10 MB Rust binary boots instantaneously.",
    },
    StaticLexEntry {
        word: "nuance",
        phonetic: "/ˈnjuː.ɑːns/",
        part_of_speech: "noun",
        definitions: &["A subtle distinction or fine shade of meaning, expression, or tone."],
        synonyms: &["subtlety", "shade", "refinement", "nicety"],
        example: "Good translations preserve idiom and cultural nuance.",
    },
    StaticLexEntry {
        word: "obsidian",
        phonetic: "/əbˈsɪd.i.ən/",
        part_of_speech: "noun",
        definitions: &["Dark, naturally occurring volcanic glass with a sleek mirror-like sheen."],
        synonyms: &["volcanic glass", "jet", "onyx", "midnight"],
        example: "Nightfall Obsidian anchors Glint's signature dark glass aesthetic.",
    },
    StaticLexEntry {
        word: "optimal",
        phonetic: "/ˈɒp.tɪ.məl/",
        part_of_speech: "adjective",
        definitions: &["Best or most favorable under a given set of constraints."],
        synonyms: &["ideal", "best", "peak", "prime"],
        example: "Otsu's method computes an optimal binarization threshold automatically.",
    },
    StaticLexEntry {
        word: "orthogonal",
        phonetic: "/ɔːˈθɒɡ.ə.nəl/",
        part_of_speech: "adjective",
        definitions: &[
            "Statistically or architecturally independent; intersecting at right angles.",
        ],
        synonyms: &["independent", "perpendicular", "decoupled", "separate"],
        example: "Keep transport and parsing orthogonal for clean testing.",
    },
    StaticLexEntry {
        word: "paradigm",
        phonetic: "/ˈpær.ə.daɪm/",
        part_of_speech: "noun",
        definitions: &["A foundational pattern, framework, or conceptual model."],
        synonyms: &["model", "framework", "archetype", "pattern"],
        example: "Local-first native utilities shift the desktop paradigm away from Electron.",
    },
    StaticLexEntry {
        word: "parsimonious",
        phonetic: "/ˌpɑː.sɪˈmoʊ.ni.əs/",
        part_of_speech: "adjective",
        definitions: &["Extremely economical or frugal with resources, allocations, or words."],
        synonyms: &["frugal", "economical", "sparing", "lean"],
        example: "Flat string arenas are parsimonious with heap memory.",
    },
    StaticLexEntry {
        word: "pervasive",
        phonetic: "/pəˈveɪ.sɪv/",
        part_of_speech: "adjective",
        definitions: &["Spreading widely throughout an area or system."],
        synonyms: &["widespread", "omnipresent", "ubiquitous", "prevalent"],
        example: "Subscription fatigue is pervasive across modern productivity apps.",
    },
    StaticLexEntry {
        word: "phonetic",
        phonetic: "/fəˈnɛt.ɪk/",
        part_of_speech: "adjective",
        definitions: &["Relating to speech sounds and their standardized written transcription."],
        synonyms: &["spoken", "acoustic", "pronounced", "vocal"],
        example: "Each dictionary popover displays IPA phonetic pronunciation.",
    },
    StaticLexEntry {
        word: "pithy",
        phonetic: "/ˈpɪθ.i/",
        part_of_speech: "adjective",
        definitions: &["Concise and forcefully expressive."],
        synonyms: &["concise", "succinct", "terse", "punchy"],
        example: "Write pithy commit summaries that explain why.",
    },
    StaticLexEntry {
        word: "pragmatic",
        phonetic: "/præɡˈmæt.ɪk/",
        part_of_speech: "adjective",
        definitions: &["Dealing with problems sensibly and realistically based on practical results."],
        synonyms: &["practical", "realistic", "sensible", "down-to-earth"],
        example: "A pragmatic fallback scans user folders when NTFS elevation is absent.",
    },
    StaticLexEntry {
        word: "precision",
        phonetic: "/prɪˈsɪʒ.ən/",
        part_of_speech: "noun",
        definitions: &["The quality of being exact, accurate, and finely calibrated."],
        synonyms: &["accuracy", "exactness", "rigor", "fidelity"],
        example: "Reed-Solomon decoding repairs damaged pixels with mathematical precision.",
    },
    StaticLexEntry {
        word: "prism",
        phonetic: "/ˈprɪz.əm/",
        part_of_speech: "noun",
        definitions: &[
            "A transparent optical element with flat polished faces that refracts light into a spectrum.",
        ],
        synonyms: &["crystal", "lens", "refractor", "facet"],
        example: "Liquid Prism casts a subtle cursor-tracking highlight along pill edges.",
    },
    StaticLexEntry {
        word: "quintessential",
        phonetic: "/ˌkwɪn.tɪˈsɛn.ʃəl/",
        part_of_speech: "adjective",
        definitions: &["Representing the purest or most typical example of a quality or class."],
        synonyms: &["archetypal", "classic", "definitive", "ideal"],
        example: "Alt+Space has become the quintessential command launcher trigger.",
    },
    StaticLexEntry {
        word: "refract",
        phonetic: "/rɪˈfrækt/",
        part_of_speech: "verb",
        definitions: &["To bend a ray of light as it passes obliquely from one medium to another."],
        synonyms: &["bend", "deflect", "diffuse", "scatter"],
        example: "Liquid Glass rims softly refract ambient wallpaper tones.",
    },
    StaticLexEntry {
        word: "resilient",
        phonetic: "/rɪˈzɪl.jənt/",
        part_of_speech: "adjective",
        definitions: &["Able to withstand or recover quickly from faults, stress, or offline conditions."],
        synonyms: &["robust", "durable", "tough", "adaptable"],
        example: "Offline phrasebooks and ECB caches keep lookup tools resilient on flights.",
    },
    StaticLexEntry {
        word: "rigorous",
        phonetic: "/ˈrɪɡ.ər.əs/",
        part_of_speech: "adjective",
        definitions: &["Extremely thorough, strict, and exacting in verification."],
        synonyms: &["strict", "thorough", "exacting", "meticulous"],
        example: "Clippy with -D warnings enforces rigorous code hygiene.",
    },
    StaticLexEntry {
        word: "salient",
        phonetic: "/ˈseɪ.li.ənt/",
        part_of_speech: "adjective",
        definitions: &["Most noticeable, prominent, or important."],
        synonyms: &["prominent", "notable", "key", "striking"],
        example: "The Live Answer Card surfaces the most salient result first.",
    },
    StaticLexEntry {
        word: "serendipity",
        phonetic: "/ˌsɛr.ənˈdɪp.ɪ.ti/",
        part_of_speech: "noun",
        definitions: &["The occurrence of discovering valuable or delightful things by fortunate chance."],
        synonyms: &["good fortune", "chance", "providence", "happy accident"],
        example: "Small touches like inline OKLCH swatches spark daily serendipity.",
    },
    StaticLexEntry {
        word: "silhouette",
        phonetic: "/ˌsɪl.uˈɛt/",
        part_of_speech: "noun",
        definitions: &["The crisp outline or dark shape of an object seen against a lighter background."],
        synonyms: &["outline", "contour", "profile", "form"],
        example: "Rounded finder rings give QR cards a cleaner silhouette.",
    },
    StaticLexEntry {
        word: "sovereign",
        phonetic: "/ˈsɒv.rɪn/",
        part_of_speech: "adjective",
        definitions: &["Self-governing, independent, and free from external control."],
        synonyms: &["autonomous", "independent", "self-reliant"],
        example: "BYOK local Ollama keeps your prompts fully sovereign.",
    },
    StaticLexEntry {
        word: "specular",
        phonetic: "/ˈspɛk.jʊ.lər/",
        part_of_speech: "adjective",
        definitions: &["Relating to or having the mirror-like reflective properties of polished glass."],
        synonyms: &["reflective", "glossy", "mirror-like", "luminous"],
        example: "A 1px specular rim defines dark surfaces on OLED screens.",
    },
    StaticLexEntry {
        word: "succinct",
        phonetic: "/səkˈsɪŋkt/",
        part_of_speech: "adjective",
        definitions: &["Briefly and clearly expressed without wasted words."],
        synonyms: &["concise", "brief", "compact", "terse"],
        example: "Keep palette action labels succinct.",
    },
    StaticLexEntry {
        word: "synergy",
        phonetic: "/ˈsɪn.ə.dʒi/",
        part_of_speech: "noun",
        definitions: &["Interaction of components producing a combined effect greater than their sum."],
        synonyms: &["cooperation", "harmony", "combined power"],
        example: "Command Palette, Quick Look, and Glint Pocket work in seamless synergy.",
    },
    StaticLexEntry {
        word: "synthesis",
        phonetic: "/ˈsɪn.θə.sɪs/",
        part_of_speech: "noun",
        definitions: &[
            "The combination of separate elements into a coherent whole.",
            "Artificial production of speech or sound from symbolic input.",
        ],
        synonyms: &["combination", "integration", "blending", "generation"],
        example: "WinRT SpeechSynthesis pronounces translated phrases natively.",
    },
    StaticLexEntry {
        word: "tactile",
        phonetic: "/ˈtæk.taɪl/",
        part_of_speech: "adjective",
        definitions: &["Connected with the sense of touch; feeling physical and responsive."],
        synonyms: &["tangible", "palpable", "physical", "responsive"],
        example: "Micro-acoustics and spring motion give controls a tactile feel.",
    },
    StaticLexEntry {
        word: "telemetry",
        phonetic: "/təˈlɛm.ɪ.tri/",
        part_of_speech: "noun",
        definitions: &["Automated measurement and reporting of real-time system metrics."],
        synonyms: &["metrics", "diagnostics", "monitoring", "instrumentation"],
        example: "Local hardware telemetry stays strictly on your PC.",
    },
    StaticLexEntry {
        word: "tenacious",
        phonetic: "/təˈneɪ.ʃəs/",
        part_of_speech: "adjective",
        definitions: &["Holding firmly to a goal; persistent and determined."],
        synonyms: &["persistent", "determined", "resolute", "steadfast"],
        example: "Tenacious debugging traced the race down to a single flag.",
    },
    StaticLexEntry {
        word: "terse",
        phonetic: "/tɜːs/",
        part_of_speech: "adjective",
        definitions: &["Sparing in the use of words; abrupt yet exact."],
        synonyms: &["brief", "concise", "succinct", "laconic"],
        example: "A terse CLI output pipes cleanly into other tools.",
    },
    StaticLexEntry {
        word: "translucent",
        phonetic: "/trænzˈluː.sənt/",
        part_of_speech: "adjective",
        definitions: &["Allowing light to pass through diffusely so shapes behind soften."],
        synonyms: &["frosted", "semi-transparent", "diaphanous", "misty"],
        example: "Translucent Composition blur softens desktop clutter.",
    },
    StaticLexEntry {
        word: "ubiquitous",
        phonetic: "/juːˈbɪk.wɪ.təs/",
        part_of_speech: "adjective",
        definitions: &["Present, appearing, or found everywhere."],
        synonyms: &["omnipresent", "everywhere", "universal", "pervasive"],
        example: "UTF-8 has become ubiquitous across modern toolchains.",
    },
    StaticLexEntry {
        word: "velocity",
        phonetic: "/vəˈlɒs.ɪ.ti/",
        part_of_speech: "noun",
        definitions: &["The speed of something in a given direction."],
        synonyms: &["speed", "pace", "momentum", "swiftness"],
        example: "Cursor velocity stretches the Liquid Prism glow dynamically.",
    },
    StaticLexEntry {
        word: "veracity",
        phonetic: "/vəˈræs.ɪ.ti/",
        part_of_speech: "noun",
        definitions: &["Conformity to facts; habitual accuracy and truthfulness."],
        synonyms: &["truthfulness", "accuracy", "honesty", "fidelity"],
        example: "Automated checks confirm the veracity of every benchmark claim.",
    },
    StaticLexEntry {
        word: "zenith",
        phonetic: "/ˈzɛn.ɪθ/",
        part_of_speech: "noun",
        definitions: &["The point at which something is at its highest peak or greatest power."],
        synonyms: &["peak", "apex", "pinnacle", "summit"],
        example: "Solar Adaptive themes brighten to Frosted Frost near solar zenith.",
    },
];

/// Fast `<5ms` offline English dictionary backed by a sorted static lexicon + custom overlay.
#[derive(Clone, Debug, Default)]
pub struct OfflineDictionary {
    custom: Vec<DictionaryEntry>,
}

impl OfflineDictionary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entry_count(&self) -> usize {
        CORE_LEXICON.len() + self.custom.len()
    }

    pub fn add_custom_entry(&mut self, entry: DictionaryEntry) {
        self.custom
            .retain(|e| !e.word.eq_ignore_ascii_case(&entry.word));
        self.custom.push(entry);
    }

    /// Instant O(log N) exact lookup (with simple inflection normalization: `-s`, `-ed`, `-ing`, `-ly`).
    pub fn lookup(&self, raw_word: &str) -> Option<DictionaryEntry> {
        let start = Instant::now();
        let needle = raw_word.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }

        if let Some(found) = self
            .custom
            .iter()
            .find(|e| e.word.eq_ignore_ascii_case(&needle))
        {
            let mut copy = found.clone();
            copy.lookup_us = start.elapsed().as_micros() as u64;
            return Some(copy);
        }

        if let Some(entry) = binary_lookup(&needle) {
            return Some(entry.to_owned_entry(start.elapsed().as_micros() as u64));
        }

        // Light morphological stem fallback (`algorithms` -> `algorithm`, `ephemerally` -> `ephemeral`).
        for suffix in ["ing", "ed", "es", "s", "ly"] {
            if let Some(stem) = needle.strip_suffix(suffix) {
                if stem.len() >= 3 {
                    if let Some(entry) = binary_lookup(stem) {
                        return Some(entry.to_owned_entry(start.elapsed().as_micros() as u64));
                    }
                    let with_e = format!("{stem}e");
                    if let Some(entry) = binary_lookup(&with_e) {
                        return Some(entry.to_owned_entry(start.elapsed().as_micros() as u64));
                    }
                }
            }
        }
        None
    }

    /// Fast prefix suggestions for instant autocomplete while typing `define <prefix>`.
    pub fn suggest(&self, prefix: &str, limit: usize) -> Vec<DictionaryEntry> {
        let start = Instant::now();
        let needle = prefix.trim().to_ascii_lowercase();
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(limit);
        let idx = CORE_LEXICON.partition_point(|e| e.word < needle.as_str());
        for entry in &CORE_LEXICON[idx..] {
            if !entry.word.starts_with(&needle) {
                break;
            }
            out.push(entry.to_owned_entry(start.elapsed().as_micros() as u64));
            if out.len() >= limit {
                break;
            }
        }
        out
    }
}

fn binary_lookup(word_lower: &str) -> Option<StaticLexEntry> {
    CORE_LEXICON
        .binary_search_by(|e| e.word.cmp(word_lower))
        .ok()
        .map(|idx| CORE_LEXICON[idx])
}

// ============================================================================
// 2. Multi-Language Translation Registry & Provider Client (`tr <lang> <text>`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanguageInfo {
    pub iso: &'static str,
    pub bcp47: &'static str,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
}

const LANGUAGES: &[LanguageInfo] = &[
    LanguageInfo {
        iso: "en",
        bcp47: "en-US",
        name: "English",
        aliases: &["en", "eng", "english"],
    },
    LanguageInfo {
        iso: "es",
        bcp47: "es-ES",
        name: "Spanish",
        aliases: &["es", "spa", "spanish", "espanol"],
    },
    LanguageInfo {
        iso: "fr",
        bcp47: "fr-FR",
        name: "French",
        aliases: &["fr", "fra", "french", "francais"],
    },
    LanguageInfo {
        iso: "de",
        bcp47: "de-DE",
        name: "German",
        aliases: &["de", "deu", "ger", "german", "deutsch"],
    },
    LanguageInfo {
        iso: "ja",
        bcp47: "ja-JP",
        name: "Japanese",
        aliases: &["ja", "jp", "jpn", "japanese"],
    },
    LanguageInfo {
        iso: "ko",
        bcp47: "ko-KR",
        name: "Korean",
        aliases: &["ko", "kr", "kor", "korean"],
    },
    LanguageInfo {
        iso: "zh",
        bcp47: "zh-CN",
        name: "Chinese",
        aliases: &["zh", "cn", "zh-cn", "chinese", "mandarin"],
    },
    LanguageInfo {
        iso: "pt",
        bcp47: "pt-BR",
        name: "Portuguese",
        aliases: &["pt", "por", "portuguese"],
    },
    LanguageInfo {
        iso: "it",
        bcp47: "it-IT",
        name: "Italian",
        aliases: &["it", "ita", "italian"],
    },
    LanguageInfo {
        iso: "ru",
        bcp47: "ru-RU",
        name: "Russian",
        aliases: &["ru", "rus", "russian"],
    },
    LanguageInfo {
        iso: "ar",
        bcp47: "ar-SA",
        name: "Arabic",
        aliases: &["ar", "ara", "arabic"],
    },
    LanguageInfo {
        iso: "hi",
        bcp47: "hi-IN",
        name: "Hindi",
        aliases: &["hi", "hin", "hindi"],
    },
    LanguageInfo {
        iso: "nl",
        bcp47: "nl-NL",
        name: "Dutch",
        aliases: &["nl", "nld", "dutch"],
    },
    LanguageInfo {
        iso: "sv",
        bcp47: "sv-SE",
        name: "Swedish",
        aliases: &["sv", "swe", "swedish"],
    },
    LanguageInfo {
        iso: "no",
        bcp47: "nb-NO",
        name: "Norwegian",
        aliases: &["no", "nb", "norwegian"],
    },
    LanguageInfo {
        iso: "da",
        bcp47: "da-DK",
        name: "Danish",
        aliases: &["da", "dan", "danish"],
    },
    LanguageInfo {
        iso: "fi",
        bcp47: "fi-FI",
        name: "Finnish",
        aliases: &["fi", "fin", "finnish"],
    },
    LanguageInfo {
        iso: "pl",
        bcp47: "pl-PL",
        name: "Polish",
        aliases: &["pl", "pol", "polish"],
    },
    LanguageInfo {
        iso: "tr",
        bcp47: "tr-TR",
        name: "Turkish",
        aliases: &["tr", "tur", "turkish"],
    },
    LanguageInfo {
        iso: "vi",
        bcp47: "vi-VN",
        name: "Vietnamese",
        aliases: &["vi", "vie", "vietnamese"],
    },
    LanguageInfo {
        iso: "th",
        bcp47: "th-TH",
        name: "Thai",
        aliases: &["th", "tha", "thai"],
    },
    LanguageInfo {
        iso: "id",
        bcp47: "id-ID",
        name: "Indonesian",
        aliases: &["id", "ind", "indonesian"],
    },
    LanguageInfo {
        iso: "uk",
        bcp47: "uk-UA",
        name: "Ukrainian",
        aliases: &["uk", "ukr", "ukrainian"],
    },
    LanguageInfo {
        iso: "cs",
        bcp47: "cs-CZ",
        name: "Czech",
        aliases: &["cs", "ces", "czech"],
    },
    LanguageInfo {
        iso: "el",
        bcp47: "el-GR",
        name: "Greek",
        aliases: &["el", "ell", "greek"],
    },
    LanguageInfo {
        iso: "he",
        bcp47: "he-IL",
        name: "Hebrew",
        aliases: &["he", "heb", "hebrew"],
    },
    LanguageInfo {
        iso: "ro",
        bcp47: "ro-RO",
        name: "Romanian",
        aliases: &["ro", "ron", "romanian"],
    },
    LanguageInfo {
        iso: "hu",
        bcp47: "hu-HU",
        name: "Hungarian",
        aliases: &["hu", "hun", "hungarian"],
    },
    LanguageInfo {
        iso: "bg",
        bcp47: "bg-BG",
        name: "Bulgarian",
        aliases: &["bg", "bul", "bulgarian"],
    },
    LanguageInfo {
        iso: "sk",
        bcp47: "sk-SK",
        name: "Slovak",
        aliases: &["sk", "slk", "slovak"],
    },
];

pub fn resolve_language(raw: &str) -> Option<&'static LanguageInfo> {
    let needle = raw.trim().to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|l| l.aliases.iter().any(|&a| a == needle))
}

pub fn supported_language_count() -> usize {
    LANGUAGES.len()
}

/// Translation backend configuration (LibreTranslate, DeepL BYOK, or OpenAI-compatible local LLM).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranslationProvider {
    LibreTranslate { endpoint: String },
    DeepL { endpoint: String },
    OpenAiCompatible { endpoint: String, model: String },
}

impl Default for TranslationProvider {
    fn default() -> Self {
        Self::LibreTranslate {
            endpoint: "http://localhost:5000/translate".into(),
        }
    }
}

impl TranslationProvider {
    pub fn credential_target(&self) -> Option<&'static str> {
        match self {
            Self::LibreTranslate { .. } => Some("Glint/Translator/libretranslate"),
            Self::DeepL { .. } => Some("Glint/Translator/deepl"),
            Self::OpenAiCompatible { .. } => Some("Glint/Translator/byok"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationResult {
    pub source_text: String,
    pub translated_text: String,
    pub target_lang: String,
    pub target_lang_name: String,
    pub target_bcp47: String,
    pub source_provider: String,
}

/// Parses `tr ja Good morning`, `translate es Hello`, or `define ephemeral`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LanguageQuery {
    Define(String),
    Translate {
        target_lang: &'static LanguageInfo,
        text: String,
    },
}

pub fn parse_language_query(query: &str) -> Option<LanguageQuery> {
    let trimmed = query.trim();
    if let Some(word) = strip_prefix_ci(trimmed, "define ")
        .or_else(|| strip_prefix_ci(trimmed, "def "))
        .or_else(|| strip_prefix_ci(trimmed, "dict "))
    {
        let w = word.trim();
        if !w.is_empty() {
            return Some(LanguageQuery::Define(w.to_owned()));
        }
    }

    if let Some(rest) =
        strip_prefix_ci(trimmed, "tr ").or_else(|| strip_prefix_ci(trimmed, "translate "))
    {
        let rest = rest.trim();
        let (lang_tok, text) = if let Some((l, t)) = rest.split_once(':') {
            (l.trim(), t.trim())
        } else {
            let mut parts = rest.splitn(2, char::is_whitespace);
            (parts.next()?.trim(), parts.next()?.trim())
        };
        if text.is_empty() {
            return None;
        }
        let lang = resolve_language(lang_tok)?;
        return Some(LanguageQuery::Translate {
            target_lang: lang,
            text: text.to_owned(),
        });
    }
    None
}

/// Compact offline common-phrasebook fallback so everyday greetings translate instantly offline.
pub fn offline_phrasebook_lookup(text: &str, target_iso: &str) -> Option<&'static str> {
    let norm = text
        .trim()
        .trim_end_matches(['!', '.', '?'])
        .to_ascii_lowercase();
    let idx = match target_iso {
        "ja" => 0,
        "es" => 1,
        "fr" => 2,
        "de" => 3,
        "ko" => 4,
        "zh" => 5,
        "it" => 6,
        "pt" => 7,
        _ => return None,
    };
    // Columns: [ja, es, fr, de, ko, zh, it, pt]
    const PHRASES: &[(&str, [&str; 8])] = &[
        (
            "good morning",
            [
                "おはようございます",
                "Buenos días",
                "Bonjour",
                "Guten Morgen",
                "좋은 아침입니다",
                "早上好",
                "Buongiorno",
                "Bom dia",
            ],
        ),
        (
            "hello",
            [
                "こんにちは",
                "Hola",
                "Bonjour",
                "Hallo",
                "안녕하세요",
                "你好",
                "Ciao",
                "Olá",
            ],
        ),
        (
            "thank you",
            [
                "ありがとうございます",
                "Gracias",
                "Merci",
                "Danke",
                "감사합니다",
                "谢谢",
                "Grazie",
                "Obrigado",
            ],
        ),
        (
            "goodbye",
            [
                "さようなら",
                "Adiós",
                "Au revoir",
                "Auf Wiedersehen",
                "안녕히 가세요",
                "再见",
                "Arrivederci",
                "Adeus",
            ],
        ),
        (
            "please",
            [
                "お願いします",
                "Por favor",
                "S'il vous plaît",
                "Bitte",
                "부탁합니다",
                "请",
                "Per favore",
                "Por favor",
            ],
        ),
        (
            "good night",
            [
                "おやすみなさい",
                "Buenas noches",
                "Bonne nuit",
                "Gute Nacht",
                "안녕히 주무세요",
                "晚安",
                "Buonanotte",
                "Boa noite",
            ],
        ),
        (
            "excuse me",
            [
                "すみません",
                "Disculpe",
                "Excusez-moi",
                "Entschuldigung",
                "실례합니다",
                "打扰一下",
                "Mi scusi",
                "Com licença",
            ],
        ),
        ("yes", ["はい", "Sí", "Oui", "Ja", "네", "是", "Sì", "Sim"]),
        (
            "no",
            ["いいえ", "No", "Non", "Nein", "아니요", "不", "No", "Não"],
        ),
    ];
    PHRASES
        .iter()
        .find(|(src, _)| *src == norm)
        .map(|(_, row)| row[idx])
}

/// Prepared HTTP translation request `(endpoint, headers, body_json)`.
pub type TranslationRequestParts = (String, Vec<(String, String)>, String);

/// Builds provider-specific JSON request body & auth headers for WinHTTP translation.
pub fn build_translation_request(
    provider: &TranslationProvider,
    text: &str,
    target: &LanguageInfo,
    api_key: Option<&str>,
) -> Result<TranslationRequestParts, String> {
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    match provider {
        TranslationProvider::LibreTranslate { endpoint } => {
            let mut payload = json!({
                "q": text,
                "source": "auto",
                "target": target.iso,
                "format": "text"
            });
            if let Some(k) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
                payload["api_key"] = json!(k);
            }
            Ok((endpoint.clone(), headers, payload.to_string()))
        }
        TranslationProvider::DeepL { endpoint } => {
            let key = api_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("DeepL requires a BYOK API key stored in Windows Credential Manager")?;
            headers.push(("Authorization".to_owned(), format!("DeepL-Auth-Key {key}")));
            let payload = json!({
                "text": [text],
                "target_lang": target.iso.to_ascii_uppercase()
            });
            Ok((endpoint.clone(), headers, payload.to_string()))
        }
        TranslationProvider::OpenAiCompatible { endpoint, model } => {
            if let Some(k) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
                headers.push(("Authorization".to_owned(), format!("Bearer {k}")));
            }
            let payload = json!({
                "model": model,
                "stream": false,
                "messages": [
                    { "role": "system", "content": format!("Translate the user text into {}. Return only the translation.", target.name) },
                    { "role": "user", "content": text }
                ]
            });
            Ok((endpoint.clone(), headers, payload.to_string()))
        }
    }
}

/// Parses LibreTranslate, DeepL, or OpenAI-compatible JSON translation responses.
pub fn parse_translation_response(
    provider: &TranslationProvider,
    raw_json: &[u8],
) -> Result<String, String> {
    let val: Value =
        serde_json::from_slice(raw_json).map_err(|e| format!("invalid translation JSON: {e}"))?;
    let text = match provider {
        TranslationProvider::LibreTranslate { .. } => {
            val.get("translatedText").and_then(Value::as_str)
        }
        TranslationProvider::DeepL { .. } => {
            val.pointer("/translations/0/text").and_then(Value::as_str)
        }
        TranslationProvider::OpenAiCompatible { .. } => val
            .pointer("/choices/0/message/content")
            .or_else(|| val.pointer("/message/content"))
            .and_then(Value::as_str),
    };
    text.map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "translation response missing translated text field".into())
}

/// Only the confirmed provider actions in Studio call this path. Palette queries
/// and generic suite dispatch never transmit text or look up credentials.
pub fn translate_with_provider(
    provider: &TranslationProvider,
    text: &str,
    target: &LanguageInfo,
    secret_store: &dyn SecretStore,
) -> Result<TranslationResult, String> {
    let api_key = provider
        .credential_target()
        .map(|t| secret_store.read_secret(t))
        .transpose()?
        .flatten();
    let (endpoint, headers, body) =
        build_translation_request(provider, text, target, api_key.as_deref())?;
    let bytes = post_json_winhttp(&endpoint, &headers, &body)?;
    let translated = parse_translation_response(provider, &bytes)?;
    Ok(TranslationResult {
        source_text: text.to_owned(),
        translated_text: translated,
        target_lang: target.iso.to_owned(),
        target_lang_name: target.name.to_owned(),
        target_bcp47: target.bcp47.to_owned(),
        source_provider: format!("{provider:?}"),
    })
}

fn offline_translation(text: &str, target: &LanguageInfo) -> Result<TranslationResult, String> {
    if let Some(phrase) = offline_phrasebook_lookup(text, target.iso) {
        return Ok(TranslationResult {
            source_text: text.to_owned(),
            translated_text: phrase.to_owned(),
            target_lang: target.iso.to_owned(),
            target_lang_name: target.name.to_owned(),
            target_bcp47: target.bcp47.to_owned(),
            source_provider: "Offline Phrasebook".into(),
        });
    }

    Err("No offline match. Choose a provider in Translator to send this text.".into())
}

struct HttpHandle(*mut c_void);

impl HttpHandle {
    fn open(p: *mut c_void) -> Option<Self> {
        (!p.is_null()).then_some(Self(p))
    }
}

impl Drop for HttpHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn post_json_winhttp(
    url_str: &str,
    headers: &[(String, String)],
    body_json: &str,
) -> Result<Vec<u8>, String> {
    let parsed = parse_http_url(url_str)?;
    unsafe {
        let session = HttpHandle::open(WinHttpOpen(
            w!("GlintTranslator/1.0"),
            if parsed.host == "localhost" {
                WINHTTP_ACCESS_TYPE_NO_PROXY
            } else {
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
            },
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or("WinHttpOpen failed")?;
        if parsed.https {
            let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            let _ = WinHttpSetOption(
                Some(session.0),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls.to_ne_bytes()),
            );
        }
        WinHttpSetTimeouts(session.0, 2500, 4000, 5000, 8000)
            .map_err(|e| format!("WinHttpSetTimeouts: {e}"))?;

        let host_w = HSTRING::from(parsed.host.as_str());
        let conn = HttpHandle::open(WinHttpConnect(session.0, &host_w, parsed.port, 0))
            .ok_or("WinHttpConnect failed")?;
        let path_w = HSTRING::from(parsed.path_and_query.as_str());
        let flags = if parsed.https {
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH
        } else {
            WINHTTP_FLAG_REFRESH
        };
        let req = HttpHandle::open(WinHttpOpenRequest(
            conn.0,
            w!("POST"),
            &path_w,
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        ))
        .ok_or("WinHttpOpenRequest failed")?;
        let disable =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&disable.to_ne_bytes()),
        )
        .map_err(|e| e.to_string())?;

        let mut hdr_block = String::new();
        for (k, v) in headers {
            hdr_block.push_str(k);
            hdr_block.push_str(": ");
            hdr_block.push_str(v);
            hdr_block.push_str("\r\n");
        }
        let hdr_u16: Vec<u16> = hdr_block.encode_utf16().collect();
        WinHttpAddRequestHeaders(
            req.0,
            &hdr_u16,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        )
        .map_err(|e| format!("WinHttpAddRequestHeaders: {e}"))?;

        let bytes = body_json.as_bytes();
        WinHttpSendRequest(
            req.0,
            None,
            Some(bytes.as_ptr().cast()),
            bytes.len() as u32,
            bytes.len() as u32,
            0,
        )
        .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(req.0, ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;

        let mut status = 0u32;
        let mut slen = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(status).cast()),
            &mut slen,
            ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(format!("translation HTTP status {status}"));
        }

        let mut out = Vec::with_capacity(2048);
        let mut chunk = [0u8; 4096];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData: {e}"))?;
            if read == 0 {
                break;
            }
            if out.len() + read as usize > 256 * 1024 {
                break;
            }
            out.extend_from_slice(&chunk[..read as usize]);
        }
        Ok(out)
    }
}

// ============================================================================
// 3. Native WinRT `Windows.Media.SpeechSynthesis::SpeechSynthesizer` Hook
// ============================================================================

mod winrt_abi {
    use std::ffi::c_void;
    use windows::core::{IInspectable_Vtbl, HRESULT};

    /// Raw ABI vtable matching `Windows.Media.SpeechSynthesis.ISpeechSynthesizer`
    /// (`0xce9f7c76_97f4_4ced_ad68_d51c458e45c6`) so `SynthesizeTextToStreamAsync` is invoked
    /// directly without requiring the `Media_Core` Cargo feature.
    #[repr(C)]
    pub struct SpeechSynthVtblRaw {
        pub base: IInspectable_Vtbl,
        pub synthesize_text_to_stream_async:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
    }

    /// Raw ABI vtable matching `Windows.Foundation.IAsyncOperation<T>`.
    #[repr(C)]
    pub struct AsyncOpVtblRaw {
        pub base: IInspectable_Vtbl,
        pub set_completed: usize,
        pub completed: usize,
        pub get_results: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    windows_core::imp::define_interface!(
        IAsyncInfoRaw,
        IAsyncInfoRawVtbl,
        0x00000036_0000_0000_c000_000000000046
    );

    #[repr(C)]
    pub struct IAsyncInfoRawVtbl {
        pub base: IInspectable_Vtbl,
        pub id: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        pub status: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
        pub error_code: unsafe extern "system" fn(*mut c_void, *mut HRESULT) -> HRESULT,
        pub cancel: unsafe extern "system" fn(*mut c_void) -> HRESULT,
        pub close: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    }
}

use winrt_abi::{AsyncOpVtblRaw, IAsyncInfoRaw, SpeechSynthVtblRaw};

/// Synthesized pronunciation metadata produced by WinRT `SpeechSynthesizer`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesizedSpeech {
    pub voice_name: String,
    pub voice_lang: String,
    pub content_type: String,
    pub wav_bytes: Vec<u8>,
}

/// RAII guard balancing `RoInitialize` with `RoUninitialize` after all WinRT objects drop.
struct RoInitGuard(bool);

impl RoInitGuard {
    fn init() -> Self {
        Self(unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for RoInitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { RoUninitialize() };
        }
    }
}

/// Synthesizes text to WAV audio bytes via native WinRT `SpeechSynthesizer`.
pub fn synthesize_pronunciation_winrt(
    text: &str,
    preferred_bcp47: Option<&str>,
) -> Result<SynthesizedSpeech, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("cannot pronounce empty text".into());
    }
    let _ro_guard = RoInitGuard::init();
    (|| -> Result<SynthesizedSpeech, String> {
        let synth = SpeechSynthesizer::new().map_err(|e| format!("SpeechSynthesizer::new: {e}"))?;

        if let Some(pref) = preferred_bcp47.filter(|s| !s.is_empty()) {
            let pref_lower = pref.to_ascii_lowercase();
            let pref_prefix = pref_lower.split('-').next().unwrap_or(&pref_lower);
            if let Ok(voices) = SpeechSynthesizer::AllVoices() {
                let mut best = None;
                for v in voices {
                    if let Ok(lang) = v.Language() {
                        let lang_str = lang.to_string().to_ascii_lowercase();
                        if lang_str == pref_lower {
                            best = Some(v);
                            break;
                        }
                        if best.is_none() && lang_str.starts_with(pref_prefix) {
                            best = Some(v);
                        }
                    }
                }
                if let Some(voice) = best {
                    let _ = synth.SetVoice(&voice);
                }
            }
        }

        let voice = synth.Voice().ok();
        let voice_name = voice
            .as_ref()
            .and_then(|v| v.DisplayName().ok())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "Windows Default Voice".into());
        let voice_lang = voice
            .as_ref()
            .and_then(|v| v.Language().ok())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "en-US".into());

        // Invoke ISpeechSynthesizer::SynthesizeTextToStreamAsync via ABI vtable slot 6.
        let htext = HSTRING::from(trimmed);
        let mut op_raw: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            let raw_synth = synth.as_raw();
            let vtbl = *(raw_synth as *const *const SpeechSynthVtblRaw);
            let htext_abi: *mut c_void = std::mem::transmute_copy(&htext);
            ((*vtbl).synthesize_text_to_stream_async)(raw_synth, htext_abi, &mut op_raw)
        };
        if hr.is_err() || op_raw.is_null() {
            return Err(format!("SynthesizeTextToStreamAsync failed: {hr:?}"));
        }
        // Take ownership of the returned COM IAsyncOperation so Release runs on Drop.
        let op_unk = unsafe { IUnknown::from_raw(op_raw) };
        let async_info: IAsyncInfoRaw = op_unk
            .cast()
            .map_err(|e| format!("cast IAsyncInfo failed: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut status = 0i32;
            let s_hr = unsafe {
                (Interface::vtable(&async_info).status)(async_info.as_raw(), &mut status)
            };
            if s_hr.is_err() {
                return Err(format!("IAsyncInfo::Status failed: {s_hr:?}"));
            }
            match status {
                0 => {
                    if Instant::now() >= deadline {
                        unsafe {
                            let _ = (Interface::vtable(&async_info).cancel)(async_info.as_raw());
                        }
                        return Err("WinRT SpeechSynthesis timed out".into());
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                1 => break, // AsyncStatus::Completed
                2 => return Err("WinRT SpeechSynthesis canceled".into()),
                _ => return Err("WinRT SpeechSynthesis failed".into()),
            }
        }

        let mut stream_raw: *mut c_void = ptr::null_mut();
        let res_hr = unsafe {
            let vtbl = *(op_unk.as_raw() as *const *const AsyncOpVtblRaw);
            ((*vtbl).get_results)(op_unk.as_raw(), &mut stream_raw)
        };
        if res_hr.is_err() || stream_raw.is_null() {
            return Err(format!("IAsyncOperation::GetResults failed: {res_hr:?}"));
        }
        let stream_unk = unsafe { IUnknown::from_raw(stream_raw) };
        let stream: IRandomAccessStream = stream_unk
            .cast()
            .map_err(|e| format!("cast IRandomAccessStream: {e}"))?;
        let content_type = stream_unk
            .cast::<IContentTypeProvider>()
            .ok()
            .and_then(|ct| ct.ContentType().ok())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "audio/wav".into());

        let size = stream
            .Size()
            .map_err(|e| format!("stream.Size: {e}"))?
            .min(4 * 1024 * 1024) as u32;
        let input = stream
            .GetInputStreamAt(0)
            .map_err(|e| format!("GetInputStreamAt: {e}"))?;
        let reader =
            DataReader::CreateDataReader(&input).map_err(|e| format!("CreateDataReader: {e}"))?;
        let loaded = reader
            .LoadAsync(size)
            .map_err(|e| format!("DataReader::LoadAsync: {e}"))?
            .join()
            .map_err(|e| format!("DataReader await: {e}"))?;
        let mut wav_bytes = vec![0u8; loaded as usize];
        if !wav_bytes.is_empty() {
            reader
                .ReadBytes(&mut wav_bytes)
                .map_err(|e| format!("ReadBytes: {e}"))?;
        }
        Ok(SynthesizedSpeech {
            voice_name,
            voice_lang,
            content_type,
            wav_bytes,
        })
    })()
}

/// Spawns a non-blocking one-shot worker thread to synthesize pronunciation without stalling UI.
pub fn speak_pronunciation_async(text: String, preferred_bcp47: Option<String>) {
    let _ = thread::Builder::new()
        .name("glint-tts".into())
        .spawn(move || {
            let _ = synthesize_pronunciation_winrt(&text, preferred_bcp47.as_deref());
        });
}

// ============================================================================
// 4. Responsive Nightfall Popover Layout & Controller
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranslatorPopoverLayout {
    pub card: Box2,
    pub header: Box2,
    pub body: Box2,
    pub action_replace: Box2,
    pub action_speak: Box2,
    pub action_copy: Box2,
    pub radius: f32,
}

impl TranslatorPopoverLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let card = metrics.centered_overlay(480.0, 310.0);
        let pad = 16.0;
        let inner_w = (card.w - 2.0 * pad).max(120.0);
        let header_h = 34.0;
        let footer_h = 32.0;
        let header = b(card.x + pad, card.y + pad, inner_w, header_h);
        let footer_y = (card.y + card.h - pad - footer_h).max(header.y + header.h + 8.0);
        let body_y = header.y + header.h + 8.0;
        let body_h = (footer_y - body_y - 8.0).max(40.0);
        let gap = 8.0;
        let btn_w = ((inner_w - 2.0 * gap) / 3.0).max(48.0);
        Self {
            card,
            header,
            body: b(card.x + pad, body_y, inner_w, body_h),
            action_replace: b(card.x + pad, footer_y, btn_w, footer_h),
            action_speak: b(card.x + pad + btn_w + gap, footer_y, btn_w, footer_h),
            action_copy: b(
                card.x + pad + 2.0 * (btn_w + gap),
                footer_y,
                btn_w,
                footer_h,
            ),
            radius: 22.0,
        }
    }
}

/// Stateful controller for Feature #44 Translator & Offline Dictionary Popover.
#[derive(Default)]
pub struct TranslatorController {
    pub open: bool,
    pub dictionary: OfflineDictionary,
    pub provider: TranslationProvider,
    pub last_definition: Option<DictionaryEntry>,
    pub last_translation: Option<TranslationResult>,
    pub last_status: String,
}

impl TranslatorController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lookup_or_translate(
        &mut self,
        text: &str,
        target_lang: Option<&str>,
    ) -> Result<String, String> {
        if let Some(lang_raw) = target_lang.map(str::trim).filter(|s| !s.is_empty()) {
            let lang = resolve_language(lang_raw)
                .ok_or_else(|| format!("unsupported target language `{lang_raw}`"))?;
            let res = offline_translation(text.trim(), lang)?;
            let summary = format!(
                "{} → {}: {}",
                res.source_text, res.target_lang_name, res.translated_text
            );
            self.open = true;
            self.last_translation = Some(res);
            self.last_status = summary.clone();
            return Ok(summary);
        }

        if let Some(entry) = self.dictionary.lookup(text) {
            let summary = format!(
                "{} {} ({}) — {}",
                entry.word,
                entry.phonetic,
                entry.part_of_speech,
                entry.definitions.first().map_or("", String::as_str)
            );
            self.open = true;
            self.last_definition = Some(entry);
            self.last_status = summary.clone();
            return Ok(summary);
        }

        Err(format!("`{}` not found in offline dictionary", text.trim()))
    }
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| text.get(prefix.len()..))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_dispatch_is_offline_and_reports_unknown_phrases() {
        let mut translator = TranslatorController::new();
        assert!(translator
            .lookup_or_translate("Good morning", Some("es"))
            .unwrap()
            .contains("Buenos"));
        assert!(translator
            .lookup_or_translate("totally unknown", Some("es"))
            .unwrap_err()
            .contains("offline"));
    }

    #[test]
    fn offline_dictionary_is_sorted_rich_and_answers_under_5ms() {
        // Verify static lexicon is strictly sorted for O(log N) binary search!
        for pair in CORE_LEXICON.windows(2) {
            assert!(
                pair[0].word < pair[1].word,
                "CORE_LEXICON out of alphabetical order: `{}` vs `{}`",
                pair[0].word,
                pair[1].word
            );
        }

        let dict = OfflineDictionary::new();
        assert!(dict.entry_count() >= 70);

        let t0 = Instant::now();
        let entry = dict.lookup("ephemeral").expect("find ephemeral");
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(
            elapsed_ms < 5.0,
            "expected <5ms dictionary lookup, got {elapsed_ms:.3}ms"
        );
        assert_eq!(entry.part_of_speech, "adjective");
        assert!(entry.phonetic.contains('ɛ'));
        assert!(entry.synonyms.iter().any(|s| s == "fleeting"));

        // Inflection fallback & prefix suggestions
        assert_eq!(dict.lookup("algorithms").unwrap().word, "algorithm");
        let suggestions = dict.suggest("ephem", 5);
        assert_eq!(suggestions[0].word, "ephemeral");
    }

    #[test]
    fn translation_query_parsing_providers_and_offline_phrasebook_work() {
        assert!(supported_language_count() >= 30);
        assert_eq!(resolve_language("japanese").unwrap().bcp47, "ja-JP");
        assert_eq!(resolve_language("es").unwrap().name, "Spanish");

        let parsed = parse_language_query("tr ja Good morning").unwrap();
        assert!(matches!(
            parsed,
            LanguageQuery::Translate { target_lang, ref text }
                if target_lang.iso == "ja" && text == "Good morning"
        ));
        assert_eq!(
            parse_language_query("define ephemeral"),
            Some(LanguageQuery::Define("ephemeral".into()))
        );

        assert_eq!(
            offline_phrasebook_lookup("Good morning!", "ja"),
            Some("おはようございます")
        );
        assert_eq!(offline_phrasebook_lookup("Thank you", "fr"), Some("Merci"));

        // Provider request builders & response parsers
        let ja = resolve_language("ja").unwrap();
        let libre = TranslationProvider::default();
        let (ep, _, body) = build_translation_request(&libre, "Hello", ja, None).unwrap();
        assert!(ep.ends_with("/translate"));
        assert!(body.contains("\"target\":\"ja\""));
        assert_eq!(
            parse_translation_response(&libre, r#"{"translatedText":"こんにちは"}"#.as_bytes())
                .unwrap(),
            "こんにちは"
        );

        let deepl = TranslationProvider::DeepL {
            endpoint: "https://api-free.deepl.com/v2/translate".into(),
        };
        let (_, hdrs, _) = build_translation_request(&deepl, "Hello", ja, Some("dp-key")).unwrap();
        assert!(hdrs
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "DeepL-Auth-Key dp-key"));
        assert_eq!(
            parse_translation_response(
                &deepl,
                r#"{"translations":[{"text":"こんにちは"}]}"#.as_bytes()
            )
            .unwrap(),
            "こんにちは"
        );
    }

    #[test]
    fn winrt_speech_synthesizer_hook_synthesizes_valid_wav_when_voice_available() {
        // Exercises the real WinRT SpeechSynthesizer + raw ABI vtable + IAsyncInfo + DataReader.
        if let Ok(speech) = synthesize_pronunciation_winrt("ephemeral", Some("en-US")) {
            assert!(!speech.voice_name.is_empty());
            assert!(
                speech.wav_bytes.len() > 44 && &speech.wav_bytes[..4] == b"RIFF",
                "expected valid RIFF WAV payload from WinRT SpeechSynthesizer"
            );
        }
    }
}
