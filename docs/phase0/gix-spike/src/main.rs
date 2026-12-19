use anyhow::{Context, Result};
use gix::odb::pack::data::output;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn pack_create(repo: &gix::Repository, want: &str, have: &[&str], thin: bool, out: &std::path::Path) -> Result<(u32, u64)> {
    let want = repo.rev_parse_single(want)?.detach();
    let have: Vec<gix::ObjectId> = have.iter().map(|h| repo.rev_parse_single(*h).map(|i| i.detach())).collect::<Result<_, _>>()?;
    let t = Instant::now();
    let commits: Vec<gix::ObjectId> = repo.rev_walk([want]).with_hidden(have).all()?
        .map(|i| i.map(|i| i.id)).collect::<Result<_, _>>()?;
    eprintln!("  walk: {} commits in {:?}", commits.len(), t.elapsed());
    let mut h = gix::odb::at(repo.objects.store_ref().path(), repo.object_hash())?; h.prevent_pack_unload(); let db = h.into_arc()?;
    let intr = AtomicBool::new(false);
    let t = Instant::now();
    let (counts, _o) = gix::odb::pack::data::output::count::objects(
        db.clone(),
        Box::new(commits.into_iter().map(Ok)),
        &gix::progress::Discard,
        &intr,
        gix::odb::pack::data::output::count::objects::Options {
            input_object_expansion: gix::odb::pack::data::output::count::objects::ObjectExpansion::TreeAdditionsComparedToAncestor,
            ..Default::default()
        },
    ).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    eprintln!("  count: {} objects in {:?}", counts.len(), t.elapsed());
    let n = counts.len() as u32;
    let t = Instant::now();
    let entries = output::entry::iter_from_counts(counts, db, Box::new(gix::progress::Discard),
        output::entry::iter_from_counts::Options { allow_thin_pack: thin, ..Default::default() })
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let entries = gix::parallel::InOrderIter::from(entries);
    let f = std::fs::File::create(out)?;
    let mut w = output::bytes::FromEntriesIter::new(entries, std::io::BufWriter::new(f), n, Default::default(), repo.object_hash());
    for r in &mut w { r.map_err(|e| anyhow::anyhow!("{e:?}"))?; }
    eprintln!("  write: {:?}", t.elapsed());
    Ok((n, std::fs::metadata(out)?.len()))
}

fn ingest(repo: &gix::Repository, pack: &std::path::Path, thin: bool) -> Result<()> {
    let mut rd = std::io::BufReader::new(std::fs::File::open(pack)?);
    let intr = AtomicBool::new(false);
    let dir = repo.objects.store_ref().path().join("pack");
    let lookup = if thin { Some(repo.objects.clone()) } else { None };
    let o = gix::odb::pack::Bundle::write_to_directory(&mut rd, Some(&dir), &mut gix::progress::Discard, &intr,
        lookup, repo.object_hash(), Default::default()).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    eprintln!("  ingest ok: index_hash={:?} pack_hash={:?}", o.index.index_hash, o.index.data_hash);
    Ok(())
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "pack" => { // pack <repo> <want> <have> <thin 0/1> <out>
            let repo = gix::open(&a[2])?;
            let (n, sz) = pack_create(&repo, &a[3], &[a[4].as_str()], a[5] == "1", a[6].as_ref())?;
            println!("objects={n} bytes={sz}");
        }
        "ingest" => { // ingest <repo> <pack> <thin> <ref> <oid>
            let repo = gix::open(&a[2])?;
            ingest(&repo, a[3].as_ref(), a[4] == "1")?;
            let oid = gix::ObjectId::from_hex(a[6].as_bytes())?;
            repo.reference(a[5].as_str(), oid, gix::refs::transaction::PreviousValue::Any, "coroh fetch").context("ref")?;
            println!("has_object={}", repo.has_object(oid));
        }
        "wt" => { // wt <repo> <dest> <commit>
            let repo = gix::open(&a[2])?;
            let id = repo.rev_parse_single(a[4].as_str())?.detach();
            let t = Instant::now();
            let (r, o) = repo.add_worktree(&a[3], gix::worktree::add::Head::Detached(id), gix::progress::Discard, &AtomicBool::new(false))
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            println!("worktree at {:?} files={} in {:?}", r.workdir(), o.files_updated, t.elapsed());
        }
        "status" => {
            let repo = gix::open(&a[2])?;
            let t = Instant::now();
            let it = repo.status(gix::progress::Discard)?
                .untracked_files(gix::status::UntrackedFiles::Files)
                .into_iter(None)?;
            let mut lines = vec![];
            for item in it {
                let item = item?;
                use gix::status::Item::*;
                match item {
                    IndexWorktree(iw) => {
                        use gix::status::index_worktree::Item as I;
                        match iw {
                            I::Modification { rela_path, status, .. } => {
                                use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};
                                let c = match status { EntryStatus::Change(Change::Removed) => " D", EntryStatus::Change(Change::Type { .. }) => " T", EntryStatus::IntentToAdd => " A", EntryStatus::Conflict { .. } => "UU", _ => " M" };
                                lines.push(format!("{c} {rela_path}"))
                            }
                            I::DirectoryContents { entry, .. } => {
                                use gix::dir::entry::Status as S;
                                match entry.status {
                                    S::Untracked => lines.push(format!("?? {}", entry.rela_path)),
                                    _ => {}
                                }
                            }
                            I::Rewrite { source, dirwalk_entry, .. } => lines.push(format!("R? {} -> {}", source.rela_path(), dirwalk_entry.rela_path)),
                        }
                    }
                    TreeIndex(c) => {
                        use gix::diff::index::ChangeRef as C;
                        match c {
                            C::Addition { location, .. } => lines.push(format!("A  {location}")),
                            C::Deletion { location, .. } => lines.push(format!("D  {location}")),
                            C::Modification { location, .. } => lines.push(format!("M  {location}")),
                            C::Rewrite { location, .. } => lines.push(format!("R  {location}")),
                        }
                    }
                }
            }
            lines.sort();
            eprintln!("status in {:?}", t.elapsed());
            for l in lines { println!("{l}"); }
        }
        "exists" => { // exists <repo> <oid>...
            let repo = gix::open(&a[2])?;
            for h in &a[3..] {
                let id = gix::ObjectId::from_hex(h.as_bytes())?;
                println!("{h} has_object={}", repo.has_object(id));
            }
        }
        "roots" => { // roots <repo> <tip>
            let repo = gix::open(&a[2])?;
            let tip = repo.rev_parse_single(a[3].as_str())?.detach();
            let t = Instant::now();
            let mut roots = vec![]; let mut n = 0;
            for c in repo.rev_walk([tip]).all()? { let c = c?; n += 1; if c.parent_ids.is_empty() { roots.push(c.id); } }
            println!("roots={roots:?} walked={n} in {:?}", t.elapsed());
        }
        _ => unreachable!(),
    }
    Ok(())
}
