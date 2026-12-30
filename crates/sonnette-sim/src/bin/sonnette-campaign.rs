//! Runs seeds of the simulation by hand, on `main` and every night
//! (`.github/workflows/`), as the `election-campaign` of Paros.
//!
//! - `sonnette-campaign run <level> <seeds> [<file>] [--minutes <n>]`: runs new seeds at
//!   a level (`calm`, `network`, `restarts`, `clocks`, `top`), spread evenly over the
//!   four shapes in which a script plays, and prints the report. It fails on a red
//!   seed, or on a move that a shape must make and no seed made. With a `file`, it writes
//!   there how many seeds of each shape made each move, and if the shape must make it.
//!   After the minutes no new seed starts. When a move is missing, it runs up to three
//!   times as many seeds before it fails.
//! - `sonnette-campaign replay <level> <seed>`: runs a seed that a report named, and
//!   prints its plan and its event stream.
//!
//! The seed says its shape, so a report has to name nothing else.

use std::fmt::Write as _;
use std::io::{BufWriter, ErrorKind, Write as _};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sonnette_sim::event::{Event, GROUP};
use sonnette_sim::judge::OF_CAMPAIGNS;
use sonnette_sim::level::Level;
use sonnette_sim::must_reach_in;
use sonnette_sim::system::{Judge, Report, campaign_of, replay};
use sonnette_sim::workload::{Plan, Shape};

const USAGE: &str = "usage: sonnette-campaign run <level> <seeds> [<file>] [--minutes <n>]
       sonnette-campaign replay <level> <seed>";

/// The shapes that a seed can have. The two others have no script and no faults that
/// more seeds would mix, and their tests run them.
const SHAPES: [Shape; 4] = [Shape::Mixed, Shape::Ring, Shape::Tree, Shape::RingTree];

/// The rarest moves that a campaign must reach happen on three seeds of a hundred. So
/// if one is missing after the seeds of a shape, as many come again, up to so many times
/// in all: a campaign must not fail by chance.
const ROUNDS: usize = 3;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["run", level, seeds, rest @ ..] => run(level, seeds, rest),
        ["replay", level, seed] => replay_one(level, seed),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn level_of(name: &str) -> Result<Level, String> {
    let mut levels = Level::ALL.into_iter();
    let level = levels.find(|level| format!("{level:?}").eq_ignore_ascii_case(name));
    level.ok_or_else(|| format!("no level {name:?}, only {:?}", Level::ALL))
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{text:?} is not a number\n{USAGE}"))
}

/// Returns whether every seed was green and every move was made.
fn run(level: &str, seeds: &str, rest: &[&str]) -> Result<bool, String> {
    let (level, seeds) = (level_of(level)?, number::<usize>(seeds)?);
    let (file, minutes) = match rest {
        [] => (None, None),
        ["--minutes", minutes] => (None, Some(*minutes)),
        [file] => (Some(*file), None),
        [file, "--minutes", minutes] => (Some(*file), Some(*minutes)),
        _ => return Err(USAGE.into()),
    };
    let minutes = minutes.map(number::<u64>).transpose()?;
    let budget = minutes.map(|minutes| Duration::from_secs(60 * minutes));

    let start = Instant::now();
    let mut draw = Draw::from_clock();
    let mut all: Option<Report> = None;
    let (mut shapes, mut counts) = (String::new(), String::new());
    let mut unreached = Vec::new();
    for (place, shape) in SHAPES.into_iter().enumerate() {
        let count = seeds / SHAPES.len() + usize::from(place < seeds % SHAPES.len());
        if count == 0 {
            continue;
        }
        // Each shape has its part of the time that is left.
        let shapes_left = u32::try_from(SHAPES.len() - place).expect("four at most");
        let part = budget.map(|budget| budget.saturating_sub(start.elapsed()) / shapes_left);
        let needed = must_reach_in(shape, level);
        let shape_start = Instant::now();
        let mut round = |left: Option<Duration>| {
            let seeds = draw.seeds(shape, count);
            campaign_of(shape, level, &seeds, left, OF_CAMPAIGNS)
        };
        let mut report = round(part);
        let is_cut = report.seeds < count;
        for _ in 1..ROUNDS {
            let left = part.map(|part| part.saturating_sub(shape_start.elapsed()));
            let is_over = left.is_some_and(|left| left.is_zero());
            if is_over || !report.is_green() || report.unreached(&needed).is_empty() {
                break;
            }
            report = report.and(round(left));
        }

        let grouped = report.moves.get(GROUP).copied().unwrap_or(0);
        let (ran, red) = (report.seeds, report.red.len());
        let _ = write!(
            shapes,
            "\n{}: {ran} seeds, {red} red, {grouped} with a group",
            name(shape)
        );
        if is_cut {
            let _ = write!(shapes, " (the time was over before all {count})");
        }
        let missing = report.unreached(&needed);
        let made = report.moves.iter().map(|(made, runs)| (*made, *runs));
        for (made, runs) in made.chain(missing.iter().map(|made| (*made, 0))) {
            let needed = if needed.contains(&made) {
                "must"
            } else {
                "may"
            };
            let _ = writeln!(counts, "{level:?}\t{shape:?}\t{needed}\t{runs}\t{made}");
        }
        unreached.extend(missing.into_iter().map(|made| (shape, made)));
        all = Some(match all {
            Some(all) => all.and(report),
            None => report,
        });
    }
    let all = all.ok_or("no seed to run")?;
    println!("{level:?}, {} s{shapes}", start.elapsed().as_secs());
    println!("all: {all}");
    for (shape, made) in &unreached {
        println!("UNREACHED {level:?}, {}: {made}", name(*shape));
    }
    for seed in all.red.keys() {
        println!("RED: sonnette-campaign replay {level:?} {seed}");
    }
    if let Some(file) = file {
        std::fs::write(file, counts).map_err(|error| format!("{file}: {error}"))?;
    }
    Ok(all.is_green() && unreached.is_empty())
}

fn name(shape: Shape) -> &'static str {
    match shape {
        Shape::Steady => "steady",
        Shape::Mixed => "one allocator",
        Shape::Ring => "a ring",
        Shape::Tree => "a tree",
        Shape::RingTree => "a ring with a tree",
        Shape::Doorman { .. } => "Doorman's scenario",
    }
}

fn shape_of(seed: u64) -> Shape {
    let [mixed, ring, tree, ring_tree] = SHAPES;
    match seed % 4 {
        0 => mixed,
        1 => ring,
        2 => tree,
        _ => ring_tree,
    }
}

/// The new seeds of a campaign: the outputs of `SplitMix64`, as those that moonpool
/// draws. It has no way to draw only those of one shape.
struct Draw(u64);

impl Draw {
    /// No two campaigns have the same seeds.
    fn from_clock() -> Self {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let nanos = since.map_or(0, |since| since.as_nanos() & u128::from(u64::MAX));
        Self(u64::try_from(nanos).unwrap_or(0))
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn seeds(&mut self, shape: Shape, count: usize) -> Vec<u64> {
        let drawn = std::iter::repeat_with(|| self.next());
        drawn
            .filter(|seed| shape_of(*seed) == shape)
            .take(count)
            .collect()
    }
}

/// Returns whether the seed was green.
fn replay_one(level: &str, seed: &str) -> Result<bool, String> {
    /// It refuses nothing: a judge gets the stream of a run.
    const PRINT: &[Judge] = &[
        OF_CAMPAIGNS[0],
        Judge {
            name: "print",
            check: print,
        },
    ];
    let (level, seed) = (level_of(level)?, number(seed)?);
    let report = replay(shape_of(seed), level, seed, PRINT);
    // No panic without a reader.
    let _ = writeln!(
        std::io::stdout(),
        "{level:?}, {}: {report}",
        name(shape_of(seed))
    );
    Ok(report.is_green())
}

fn print(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut out = BufWriter::new(std::io::stdout().lock());
    let mut write = || -> std::io::Result<()> {
        writeln!(out, "{plan:#?}")?;
        for event in events {
            let (seconds, nanos) = (event.at / 1_000_000_000, event.at % 1_000_000_000);
            writeln!(out, "{seconds}.{nanos:09} {:?}", event.what)?;
        }
        out.flush()
    };
    match write() {
        // The reader has closed the pipe, as `head` does.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => written.map_err(|error| error.to_string()),
    }
}
