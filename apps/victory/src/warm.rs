//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`).
//! Those earlier runs drew with are made by one process, through the pipeline
//! library, which it saves ([`keep_used`]): a run loads them from there. The
//! others are made in processes of their own, several at once, for the
//! driver's cache: a compiler that crashes or hangs costs one pipeline.
//!
//! Made that second way, the ones runs draw with were not all there for the
//! run that followed (RTX 3050, measured 2026-11-30): 200 pipelines eight
//! processes had made at once in 31 s took one more process, eight at a
//! time, 32 s to make again, while 200 a single process had made took the
//! next process 3 s instead of 54. The run after a new translation made 132
//! of its 2,857 itself while it loaded; its first world frame took 30 s and
//! the title's watchdog ended it.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

pub fn run(
    jobs: Option<usize>,
    limit: Option<usize>,
    again: bool,
    used: bool,
    these: Option<String>,
    keep: Option<PathBuf>,
) -> Result<()> {
    let dir = folder()?;
    if let Some(these) = these {
        return make(&dir, &these);
    }
    if let Some(list) = keep {
        return keep_listed(&dir, &list, jobs.unwrap_or(1));
    }
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    let fingerprint = known::fingerprint();
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(&dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let mut done: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ')
            && of == fingerprint
        {
            done.insert(key);
        }
    }
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    // Those earlier runs drew with first, the others in no order (by key).
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            (again || !done.contains(key)) && !bad.contains(key) && (!used || early.contains(key))
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    all.truncate(limit.unwrap_or(usize::MAX));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    println!(
        "{} pipelines known, {} made before ({fingerprint}), {} bad; {} to make, {jobs} processes",
        keys.len(),
        done.len(),
        bad.len(),
        all.len()
    );
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // Those earlier runs drew with, made for this translator and driver
    // before or to make now: into the pipeline library (those it holds
    // already are only loaded).
    let making: HashSet<usize> = all.iter().copied().collect();
    let kept: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            early.contains(key) && !bad.contains(key) && (done.contains(key) || making.contains(&n))
        })
        .collect();
    keep_used(&dir, &keys, &kept, jobs, start_keeper, |n| {
        if !done.contains(keys[n].as_str()) {
            let _ = writeln!(lock(&done_out), "{fingerprint} {}", keys[n]);
        }
    })?;
    // The others: for the driver's cache.
    all.retain(|&n| !early.contains(keys[n].as_str()));
    if all.is_empty() {
        return Ok(());
    }
    let began = Instant::now();
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    run_batches(
        &all,
        jobs,
        start_worker,
        |n, ms, there| {
            if ms >= SLOW_MS {
                let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
            }
            let mut state = lock(&state);
            state.0.push(ms);
            state.1 += usize::from(!there);
            let count = state.0.len();
            if count.is_multiple_of(1000) {
                println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
            }
            drop(state);
            let _ = writeln!(lock(&done_out), "{fingerprint} {}", keys[n]);
        },
        |n, why| {
            println!("pipeline {n} {}: {why}", keys[n]);
            let _ = writeln!(lock(&bad_out), "{} {why}", keys[n]);
            lock(&state).2 += 1;
        },
    )?;
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    Ok(())
}

/// What a line of a worker's says.
#[derive(Debug, PartialEq)]
enum Told {
    /// It begins the pipeline with this number.
    At(usize),
    /// That pipeline came out: milliseconds, and whether it has a host pipeline.
    Made(usize, f64, bool),
    /// The library is saved: host pipelines it did not hold, those it held,
    /// title pipelines with none, bytes written.
    Kept([u64; 4]),
}

fn told(line: &str) -> Option<Told> {
    let mut words = line.split(' ');
    match words.next()? {
        "at" => Some(Told::At(words.next()?.parse().ok()?)),
        "made" => {
            let (n, ms, there) = (words.next()?, words.next()?, words.next()?);
            Some(Told::Made(n.parse().ok()?, ms.parse().ok()?, there == "1"))
        }
        "kept" => {
            let mut numbers = [0; 4];
            for n in &mut numbers {
                *n = words.next()?.parse().ok()?;
            }
            Some(Told::Kept(numbers))
        }
        _ => None,
    }
}

/// Processes [`keep_used`] starts at most. One that ends early names a
/// pipeline that is left out from then on, or those to make one at a time.
const MOST_STARTS: usize = 40;

/// The pipelines `these` (numbers in the file; those earlier runs drew with)
/// are made by one process, `jobs` at a time, through the pipeline library,
/// which it saves: a run starts exactly those while it loads, and loads them
/// from the library; one it does not find there it makes itself, behind the
/// title's loading. `start` starts that process, given the file of their
/// numbers and how many at a time; `made` is told each that came out.
///
/// A compiler that ends the process: the pipeline alone in the making then is
/// left out from now on (`warm-bad.txt`), as one that ends a process of the
/// others' is; several in the making are made again one at a time, which
/// names it. What the process saved until then stays (it saves every 20 s).
fn keep_used(
    dir: &Path,
    keys: &[String],
    these: &[usize],
    jobs: usize,
    mut start: impl FnMut(&Path, usize) -> Result<Child>,
    mut made: impl FnMut(usize),
) -> Result<()> {
    if these.is_empty() {
        return Ok(());
    }
    let began = Instant::now();
    println!("{} of them are ones earlier runs drew with: made into the pipeline library, {jobs} at once", these.len());
    let list = dir.join("warm-keep.txt");
    let mut left = these.to_vec();
    let mut suspects: Vec<usize> = Vec::new();
    // Host pipelines the library did not hold, those it held, title pipelines
    // with none; the bytes of its last save.
    let (mut totals, mut written) = ([0u64; 3], 0);
    let mut count = 0usize;
    for _ in 0..MOST_STARTS {
        let (batch, threads) = if suspects.is_empty() { (left.clone(), jobs) } else { (suspects.clone(), 1) };
        if batch.is_empty() {
            break;
        }
        let numbers: Vec<String> = batch.iter().map(usize::to_string).collect();
        std::fs::write(&list, numbers.join("\n")).with_context(|| format!("could not write {}", list.display()))?;
        let (mut making, mut came, mut kept) = (HashSet::new(), HashSet::new(), None);
        let outcome = start(&list, threads).context("could not start the process that makes them").and_then(|process| {
            child_told(process, |told| match told {
                Told::At(n) => {
                    making.insert(n);
                }
                Told::Made(n, ..) => {
                    making.remove(&n);
                    came.insert(n);
                    made(n);
                    count += 1;
                    if count.is_multiple_of(250) {
                        println!("{count} of {}, {:.0} s", these.len(), began.elapsed().as_secs_f64());
                    }
                }
                Told::Kept(numbers) => kept = Some(numbers),
            })
        });
        let _ = std::fs::remove_file(&list);
        let ended = outcome?;
        if let Some([made, loaded, refused, bytes]) = kept {
            for (total, n) in totals.iter_mut().zip([made, loaded, refused]) {
                *total += n;
            }
            written = bytes.max(written);
        }
        let why = match (ended, kept) {
            // All of them, also one the files do not hold (it tells nothing).
            (None, Some(_)) => {
                left.retain(|n| !batch.contains(n));
                suspects.clear();
                continue;
            }
            (Some((_, why)), _) => why,
            (None, None) => "it ended without its report".to_owned(),
        };
        left.retain(|n| !came.contains(n));
        suspects.retain(|n| !came.contains(n));
        let mut during: Vec<usize> = making.into_iter().collect();
        during.sort_unstable();
        match during[..] {
            [] => anyhow::bail!(
                "the pipeline library was not completed: the process that makes its pipelines ended with none in the making ({why}); what it saved until then stays"
            ),
            [n] => {
                println!("pipeline {n} {}: {why}", keys[n]);
                let mut bad = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("warm-bad.txt"))?;
                writeln!(bad, "{} {why}", keys[n])?;
                left.retain(|&other| other != n);
                suspects.retain(|&other| other != n);
            }
            _ => suspects = during,
        }
    }
    anyhow::ensure!(
        left.is_empty(),
        "the pipeline library was not completed: {MOST_STARTS} processes ended early, {} pipelines are left; what was saved stays",
        left.len()
    );
    let [made, loaded, refused] = totals;
    println!(
        "{made} made and saved in the pipeline library, {loaded} were there ({refused} have no host pipeline); {} MB written, {:.0} s",
        written >> 20,
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn start_keeper(list: &Path, jobs: usize) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    const IDLE_PRIORITY_CLASS: u32 = 0x40;
    let exe = std::env::current_exe().context("could not locate the executable")?;
    Command::new(&exe)
        .args(["warm", "--jobs", &jobs.to_string(), "--keep"])
        .arg(list)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(IDLE_PRIORITY_CLASS)
        .spawn()
        .with_context(|| format!("could not spawn {}", exe.display()))
}

fn run_batches(
    all: &[usize],
    jobs: usize,
    start: impl Fn(&[usize]) -> Result<Child> + Sync,
    each: impl Fn(usize, f64, bool) + Sync,
    bad: impl Fn(usize, String) + Sync,
) -> Result<()> {
    let chunks: Vec<&[usize]> = all.chunks(AT_ONCE).collect();
    let next = AtomicUsize::new(0);
    // Stop launching workers after a setup failure. In-flight workers can still report.
    let failure = OnceLock::new();
    std::thread::scope(|s| {
        for _ in 0..jobs.min(chunks.len()) {
            s.spawn(|| {
                while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut rest = chunk;
                    while !rest.is_empty() {
                        if failure.get().is_some() {
                            return;
                        }
                        let outcome = start(rest)
                            .context("could not start warm worker")
                            .and_then(|process| child(process, &each));
                        match outcome {
                            Ok(Some((made, why))) => {
                                let remaining = &rest[made.min(rest.len())..];
                                let Some((&n, after)) = remaining.split_first() else {
                                    break;
                                };
                                bad(n, why);
                                rest = after;
                            }
                            Ok(None) => break,
                            Err(error) => {
                                let _ = failure.set(error);
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    failure.into_inner().map_or(Ok(()), Err)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn start_worker(these: &[usize]) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    const IDLE_PRIORITY_CLASS: u32 = 0x40;
    let exe = std::env::current_exe().context("could not locate the warm worker executable")?;
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    Command::new(&exe)
        .args(["warm", "--these", &list.join(",")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(IDLE_PRIORITY_CLASS)
        .spawn()
        .with_context(|| format!("could not spawn {}", exe.display()))
}

/// On abnormal exit, return the number of reports before the failure and the exit reason.
fn child(process: Child, mut each: impl FnMut(usize, f64, bool)) -> Result<Option<(usize, String)>> {
    child_told(process, |told| {
        if let Told::Made(n, ms, there) = told {
            each(n, ms, there);
        }
    })
}

/// As [`child`], with every line the process wrote that says something.
fn child_told(mut process: Child, mut each: impl FnMut(Told)) -> Result<Option<(usize, String)>> {
    let Some(out) = process.stdout.take() else {
        let _ = process.kill();
        process.wait().context("warm worker stdout unavailable, failed to reap worker")?;
        anyhow::bail!("warm worker stdout unavailable");
    };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            if let Some(told) = told(&line) {
                made += usize::from(matches!(told, Told::Made(..)));
                each(told);
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        return Ok(None);
    }
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    Ok(Some((made, why)))
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    known::make(dir, &these, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    std::process::exit(0)
}

/// What the process that saves them does: the pipelines numbered in the file
/// `list`, `jobs` at a time.
fn keep_listed(dir: &Path, list: &Path, jobs: usize) -> Result<()> {
    let these: Vec<usize> = std::fs::read_to_string(list)
        .with_context(|| format!("--keep {}", list.display()))?
        .split_whitespace()
        .map(|n| n.parse().context("--keep"))
        .collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let out = Mutex::new(std::io::stdout());
    let tell = |line: String| {
        let mut out = lock(&out);
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    };
    let kept = known::keep(dir, &these, jobs, |n, came| {
        tell(match came {
            None => format!("at {n}"),
            Some((ms, there)) => format!("made {n} {ms:.2} {}", u8::from(there)),
        });
    });
    tell(format!("kept {} {} {} {}", kept.made, kept.loaded, kept.refused, kept.bytes));
    // Without what a run's end does (the library is saved; the host's threads).
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    fn fake_child(script: &str, stdout: Stdio) -> Result<Child> {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        Ok(Command::new(cmd)
            .args(["/d", "/c"])
            .raw_arg(script)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()?)
    }

    #[test]
    fn missing_executable_leaves_the_batch_pending() {
        let missing = std::env::temp_dir().join(format!("victory-missing-worker-{}.exe", std::process::id()));
        assert!(!missing.try_exists().unwrap());
        let starts = AtomicUsize::new(0);
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        let result = run_batches(
            &[7, 8, 9],
            1,
            |_| {
                starts.fetch_add(1, Ordering::Relaxed);
                Ok(Command::new(&missing).spawn()?)
            },
            |n, _, _| lock(&done).push(n),
            |n, _| lock(&bad).push(n),
        );
        assert_eq!(starts.load(Ordering::Relaxed), 1);
        assert!(lock(&done).is_empty());
        assert!(lock(&bad).is_empty());
        let error = result.unwrap_err();
        assert!(error.to_string().contains("start warm worker"));
        assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn missing_stdout_is_a_startup_failure() {
        let error = run_batches(
            &[1, 2],
            1,
            |_| fake_child("exit /b 0", Stdio::null()),
            |_, _, _| panic!("unexpected completion"),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("stdout"));
    }

    #[test]
    fn worker_exit_records_the_failed_pipeline_and_resumes() {
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9],
            1,
            |rest| match rest {
                [7, 8, 9] => fake_child("echo made 7 3.5 1&exit /b 7", Stdio::piped()),
                [9] => fake_child("echo made 9 2.0 0", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |n, ms, there| lock(&done).push((n, ms, there)),
            |n, why| lock(&bad).push((n, why)),
        )
        .unwrap();
        assert_eq!(*lock(&done), [(7, 3.5, true), (9, 2.0, false)]);
        let bad = lock(&bad);
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].0, 8);
        assert!(!bad[0].1.is_empty());
    }

    #[test]
    fn a_workers_lines_are_read() {
        assert_eq!(told("at 12"), Some(Told::At(12)));
        assert_eq!(told("made 7 3.50 1"), Some(Told::Made(7, 3.5, true)));
        assert_eq!(told("made 7 3.50 0"), Some(Told::Made(7, 3.5, false)));
        assert_eq!(told("kept 3 40 1 4096"), Some(Told::Kept([3, 40, 1, 4096])));
        // A line cut short, a number that is none, and what the host logs.
        for line in ["made 7 3.50", "made 7 x 1", "kept 3 40 1", "at", "", "2026-11-30T17:05:46Z  INFO victory_gpu::host: at 3"] {
            assert_eq!(told(line), None, "{line:?}");
        }
    }

    /// What [`keep_used`] did with the pipelines 1, 2 and 3 of four, eight at
    /// a time, when the processes it starts run `scripts` in turn: its
    /// result, each start (the numbers it was given, how many at a time),
    /// those told made, and the bad ones' file.
    #[allow(clippy::type_complexity)]
    fn kept_with(scripts: &[&str]) -> (Result<()>, Vec<(String, usize)>, Vec<usize>, String, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let keys: Vec<String> = ["aa", "bb", "cc", "dd"].iter().map(|k| k.repeat(16)).collect();
        let (mut starts, mut made) = (Vec::new(), Vec::new());
        let result = keep_used(
            dir.path(),
            &keys,
            &[1, 2, 3],
            8,
            |list, threads| {
                starts.push((std::fs::read_to_string(list)?, threads));
                let script = scripts.get(starts.len() - 1).context("a start too many")?;
                fake_child(script, Stdio::piped())
            },
            |n| made.push(n),
        );
        assert!(!dir.path().join("warm-keep.txt").exists());
        let bad = std::fs::read_to_string(dir.path().join("warm-bad.txt")).unwrap_or_default();
        (result, starts, made, bad, keys)
    }

    #[test]
    fn the_pipelines_runs_drew_with_are_given_to_one_process() {
        let (result, starts, made, bad, _) =
            kept_with(&["echo at 1&echo made 1 2.5 1&echo at 3&echo at 2&echo made 2 1.0 1&echo made 3 4 0&echo kept 2 0 1 4096"]);
        result.unwrap();
        assert_eq!(starts, [("1\n2\n3".to_owned(), 8)]);
        assert_eq!(made, [1, 2, 3]);
        assert_eq!(bad, "");
    }

    #[test]
    fn a_pipeline_that_ends_the_process_is_left_out_and_the_rest_made() {
        let (result, starts, made, bad, keys) = kept_with(&[
            "echo at 1&echo made 1 2.5 1&echo at 2&exit /b 7",
            "echo at 3&echo made 3 1.0 1&echo kept 1 0 0 4096",
        ]);
        result.unwrap();
        assert_eq!(starts, [("1\n2\n3".to_owned(), 8), ("3".to_owned(), 8)]);
        assert_eq!(made, [1, 3]);
        assert!(bad.starts_with(&keys[2]) && bad.lines().count() == 1, "{bad}");
    }

    #[test]
    fn several_in_the_making_are_made_one_at_a_time_to_name_the_one() {
        let (result, starts, made, bad, keys) = kept_with(&[
            "echo at 1&echo at 2&echo at 3&echo made 3 1.0 1&exit /b 7",
            "echo at 1&echo made 1 1.0 1&echo at 2&exit /b 7",
        ]);
        result.unwrap();
        assert_eq!(starts, [("1\n2\n3".to_owned(), 8), ("1\n2".to_owned(), 1)]);
        assert_eq!(made, [3, 1]);
        assert!(bad.starts_with(&keys[2]) && bad.lines().count() == 1, "{bad}");
    }

    #[test]
    fn suspects_that_come_out_alone_are_not_called_bad() {
        let (result, starts, made, bad, _) = kept_with(&[
            "echo at 1&echo at 2&exit /b 7",
            "echo at 1&echo made 1 1.0 1&echo at 2&echo made 2 1.0 1&echo kept 2 0 0 4096",
            "echo at 3&echo made 3 1.0 1&echo kept 1 2 0 4096",
        ]);
        result.unwrap();
        assert_eq!(starts, [("1\n2\n3".to_owned(), 8), ("1\n2".to_owned(), 1), ("3".to_owned(), 8)]);
        assert_eq!(made, [1, 2, 3]);
        assert_eq!(bad, "");
    }

    #[test]
    fn a_process_that_ends_with_none_in_the_making_is_an_error() {
        // Without its report, and before it began one.
        for script in ["echo at 1&echo made 1 2.5 1", "exit /b 7"] {
            let (result, starts, _, bad, _) = kept_with(&[script]);
            let said = format!("{:#}", result.unwrap_err());
            assert!(said.contains("not completed"), "{said}");
            assert_eq!(starts.len(), 1);
            assert_eq!(bad, "");
        }
    }

    #[test]
    fn startup_failure_preserves_another_workers_completion() {
        // Hold the failed start until its peer has reported the only key in its chunk.
        let keys: Vec<_> = (0..=AT_ONCE).collect();
        let (confirmed, received) = std::sync::mpsc::channel();
        let received = Mutex::new(received);
        let error = run_batches(
            &keys,
            2,
            |chunk| {
                if chunk[0] == 0 {
                    assert_eq!(lock(&received).recv_timeout(Duration::from_secs(5)).unwrap(), AT_ONCE);
                    anyhow::bail!("worker unavailable")
                }
                fake_child(&format!("echo made {AT_ONCE} 1 1"), Stdio::piped())
            },
            |n, _, _| confirmed.send(n).unwrap(),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("worker unavailable"));
    }
}
