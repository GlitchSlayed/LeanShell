//! Portable launcher microbenchmark. This exercises real core search on a synthetic
//! catalogue, not Windows indexing, GPU drawing, IPC or end-to-end input latency.
//! Run: cargo run --locked -p leanshell-core --release --example search_bench

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::time::Instant;

use leanshell_core::{AppEntry, Config, History, Searcher};

const NOW: u64 = 1_000_000;
const ROUNDS: usize = 31;
const CASES: [(&str, [&str; 8]); 4] = [
    ("broad", ["e", "a", "s", "c", "p", "o", "t", "i"]),
    (
        "specific",
        [
            "^vis",
            "vsc",
            "note",
            "term",
            "cmd",
            "'edge !dev",
            "absent123",
            "camera",
        ],
    ),
    (
        "unicode",
        ["日本", "café", "🎥", "editor", "İs", "Пров", "e\u{301}", "工具"],
    ),
    (
        "mixed",
        ["", "2+2", "?report", "> help", "www.example.org", "wt", "vs", "studio"],
    ),
];

fn fixture(count: usize) -> (Vec<AppEntry>, History) {
    let seeds = [
        ("Control Panel", "control"),
        ("Calculator", "calc"),
        ("Quick Assist", "assist"),
        ("PowerShell", "pwsh"),
        ("Visual Studio Code", "code"),
        ("Windows Terminal", "wt"),
        ("Google Chrome", "chrome"),
        ("Command Prompt", "cmd"),
        ("Notepad", "notepad"),
        ("Paint", "mspaint"),
        ("Camera", "camera"),
        ("Microsoft Edge", "msedge"),
        ("Firefox", "firefox"),
        ("Excel", "excel"),
        ("Word", "winword"),
        ("Outlook", "outlook"),
        ("Teams", "teams"),
        ("File Explorer", "explorer"),
        ("Café Notes", "cafe"),
        ("日本語 Editor", "editor"),
        ("e\u{301} Studio", "studio"),
        ("🎥 Capture", "record"),
        ("İstanbul Maps", "maps"),
        ("Проводник", "files"),
        ("开发工具", "tools"),
    ];
    let mut history = History::default();
    let apps = (0..count)
        .map(|n| {
            let (stem, alias) = seeds[n % seeds.len()];
            let group = n / seeds.len();
            let name = match group {
                0 => stem.into(),
                g if g % 3 == 0 => format!("Group {g} {stem}"),
                _ => format!("{stem} {group}"),
            };
            let id = format!("demo:{n}");
            if n % 7 == 0 {
                history.record(&id, NOW - n as u64 * 60);
            }
            AppEntry {
                name,
                aliases: vec![alias.into()],
                id,
                path: None,
            }
        })
        .collect();
    (apps, history)
}

fn main() {
    let mut searcher = Searcher::new();
    let config = Config::default();
    println!("apps,case,median_us_per_query,p95_us_per_query,output_hash");
    for count in [256, 4096] {
        let (apps, history) = fixture(count);
        for (label, queries) in CASES {
            // Outside the timed section: fingerprint result order, identity and text ranges.
            let mut fingerprint = DefaultHasher::new();
            for query in queries {
                let items = searcher.search(query, &apps, &history, &config, NOW);
                items.len().hash(&mut fingerprint);
                for item in items {
                    std::mem::discriminant(&item.kind).hash(&mut fingerprint);
                    item.title.hash(&mut fingerprint);
                    item.icon.hash(&mut fingerprint);
                    item.highlights.hash(&mut fingerprint);
                }
            }
            let mut run = || {
                let start = Instant::now();
                for query in queries {
                    black_box(searcher.search(black_box(query), &apps, &history, &config, NOW));
                }
                start.elapsed().as_secs_f64() * 1e6 / queries.len() as f64
            };
            for _ in 0..5 {
                run();
            }
            let mut samples = std::array::from_fn::<_, ROUNDS, _>(|_| run());
            samples.sort_unstable_by(f64::total_cmp);
            println!(
                "{count},{label},{:.2},{:.2},{:016x}",
                samples[ROUNDS / 2],
                samples[(95 * ROUNDS).div_ceil(100) - 1],
                fingerprint.finish(),
            );
        }
    }
}
