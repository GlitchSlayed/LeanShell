//! Pure candidate ranking, not a live Windows Search or Everything query.
//! cargo run --release --locked -p leanshell-core --example file_search_bench

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use leanshell_core::file_search::{FileRequest, Row, rank};
use leanshell_core::search::NameMatcher;

const PROFILE: &str = r"c:\users\demo";

fn catalogue(count: usize) -> Vec<Row> {
    let folders = [
        "Desktop",
        "Projects",
        "Downloads",
        "OneDrive - Work",
        "Archive",
        "Music",
    ];
    let names = [
        "Setup",
        "Installation Notes",
        "Meeting Notes",
        "Report",
        "Café Menu",
        "Q32024_bugreporting",
    ];
    let extensions = ["pdf", "lnk", "txt", "md", "docx"];
    (0..count)
        .map(|i| {
            let folder = folders[(i / names.len()) % folders.len()];
            let name = format!("{} {i:04}.{}", names[i % names.len()], extensions[i % extensions.len()]);
            Row {
                path: format!(r"C:\Users\Demo\{folder}\{name}"),
                name,
                is_folder: false,
            }
        })
        .collect()
}

fn main() {
    let mut matcher = NameMatcher::new();
    let exclude: Arc<[String]> = leanshell_core::Config::default().file_search_exclude.into();
    println!("rows,limit,median_us_per_query,p95_us_per_query,output_hash");
    for count in [100, 500] {
        let passes = [catalogue(count)];
        for limit in [5, 30] {
            let requests =
                ["e", "t", "note", "setup", "2024 report", "café", "report", "absent"].map(|query| FileRequest {
                    query: query.into(),
                    limit,
                    exclude: Arc::clone(&exclude),
                    everything: false,
                });
            let mut fingerprint = DefaultHasher::new();
            for request in &requests {
                let hits = rank(&passes, request, PROFILE, &mut matcher);
                hits.len().hash(&mut fingerprint);
                for hit in hits {
                    hit.path.hash(&mut fingerprint);
                    hit.name.hash(&mut fingerprint);
                    hit.is_folder.hash(&mut fingerprint);
                    hit.highlights.hash(&mut fingerprint);
                    hit.icon_key.hash(&mut fingerprint);
                }
            }
            let mut run = || {
                let start = Instant::now();
                for request in &requests {
                    black_box(rank(black_box(&passes), request, PROFILE, &mut matcher));
                }
                start.elapsed().as_secs_f64() * 1e6 / requests.len() as f64
            };
            for _ in 0..5 {
                run();
            }
            let mut timings: [f64; 51] = std::array::from_fn(|_| run());
            timings.sort_unstable_by(f64::total_cmp);
            println!(
                "{count},{limit},{:.2},{:.2},{:016x}",
                timings[25],
                timings[48],
                fingerprint.finish()
            );
        }
    }
}
