//! PDFs as Office files, to look at: `to_office <out folder> <pdf>...`, with
//! `PAGIFY_PAGES` the most pages to take of each.

use pagify_shell::{office, Session};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = std::path::PathBuf::from(args.next().expect("an out folder"));
    let most: usize = std::env::var("PAGIFY_PAGES").ok().and_then(|n| n.parse().ok()).unwrap_or(usize::MAX);
    for file in args {
        let session = match Session::open(&file) {
            Ok(session) => session,
            Err(e) => {
                println!("{file}: {e}");
                continue;
            }
        };
        let pages: Vec<usize> = (0..session.page_count().expect("pages").min(most)).collect();
        let stem = std::path::Path::new(&file).file_stem().unwrap().to_string_lossy().into_owned();
        for to in [office::For::Word, office::For::Excel, office::For::Slides] {
            let started = std::time::Instant::now();
            match office::write(&session, &pages, to, &mut |_| None, &mut || Ok(())) {
                Ok(bytes) => {
                    println!("{stem}.{} {} pages, {} KB, {:.1} s", to.extension(), pages.len(), bytes.len() / 1024, started.elapsed().as_secs_f32());
                    std::fs::write(out.join(format!("{stem}.{}", to.extension())), bytes).expect("written");
                }
                Err(why) => println!("{stem}.{}: {why}", to.extension()),
            }
        }
    }
}
