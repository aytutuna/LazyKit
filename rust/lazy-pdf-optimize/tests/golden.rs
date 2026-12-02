// The optimize golden of the reference engine (testdata/pdf/optimize): one line of input is "<op> <argument>", the output
// the lines the reference printed. Deflate output differs between implementations, so the optimize lines are counts.
// The ops that belong to ports not made yet are listed in UNPORTED and checked only for being in the golden.

mod common;

use common::{dirty, golden, open};
use lazy_pdf_optimize::{JpegCodec, Options, Preset, SpaceKind, audit, optimize, sanitize};

const UNPORTED: [&str; 1] = ["linearize"];

fn expected() -> Vec<(String, Vec<String>)> {
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    for line in golden("optimize/optimize-output.txt").lines() {
        if let Some(command) = line.strip_prefix("> ") {
            blocks.push((command.to_string(), Vec::new()));
        } else if let Some(output) = line.strip_prefix("< ") {
            blocks.last_mut().unwrap().1.push(output.to_string());
        }
    }
    blocks
}

fn spell(findings: &[sanitize::Finding]) -> String {
    findings
        .iter()
        .filter(|f| f.item <= sanitize::Item::Signatures)
        .map(|f| format!("{}={}", f.item.name(), f.count))
        .collect::<Vec<_>>()
        .join(" ")
}

fn run(op: &str, argument: &str) -> Vec<String> {
    let mut doc = open(dirty());
    match op {
        "audit" => {
            assert_eq!(argument, "dirty");
            let found = audit::run(&mut doc);
            let mut lines = vec![format!("size {}", found.file_size)];
            lines.extend(
                SpaceKind::ALL
                    .iter()
                    .map(|k| format!("{} {}", k.name(), found.of(*k))),
            );
            lines
        }
        "optimize" => {
            let preset = match argument {
                "small" => Preset::Small,
                "balanced" => Preset::Balanced,
                _ => Preset::HighQuality,
            };
            let result = optimize(&mut doc, &Options::preset(preset), Some(&JpegCodec)).unwrap();
            vec![
                result
                    .steps
                    .iter()
                    .map(|(s, n)| format!("{}={n}", s.name()))
                    .collect::<Vec<_>>()
                    .join(" "),
                format!("notes {}", result.notes.len()),
            ]
        }
        "scan" => {
            let found = sanitize::scan(&mut doc).unwrap();
            vec![spell(&found)]
        }
        "sanitize" => {
            let result = sanitize::sanitize(&mut doc, &sanitize::Options::default()).unwrap();
            vec![
                format!("removed {}", spell(&result.removed)),
                format!("kept {}", spell(&result.kept)),
            ]
        }
        other => panic!("no runner for {other}"),
    }
}

#[test]
fn the_golden_matches() {
    let mut ported = 0;
    for (command, output) in expected() {
        let (op, argument) = command.split_once(' ').unwrap();
        if UNPORTED.contains(&op) {
            continue;
        }
        assert_eq!(run(op, argument), output, "{command}");
        ported += 1;
    }
    assert_eq!(ported, 6);
}

#[test]
fn every_op_of_the_golden_is_known() {
    let input = golden("optimize/optimize-input.txt");
    let ops: Vec<&str> = input
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with("# "))
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(ops.len(), 10);
    for op in ops {
        assert!(
            UNPORTED.contains(&op) || matches!(op, "audit" | "optimize" | "scan" | "sanitize"),
            "{op}"
        );
    }
}
