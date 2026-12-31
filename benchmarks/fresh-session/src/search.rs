//! Hard to find, quick to confirm: one of many small price rules does not do what it says.
//!
//! Session 1 looks for the fault but may not change code, session 2 starts from nothing and fixes
//! it. Agents cannot run code here, so finding means reading many files. `told` gets the answer in
//! its prompt and shows the best that any memory could do.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::sessions::{compare, summary, two_sessions, Case};
use crate::{copy_dir, hash, queue, rows, run_tests, MODEL};

const SIZE: usize = 60;
const SIDES: [&str; 3] = ["claude_md", "claude_md_palace", "told"];
const SHOPS: [&str; 3] = ["garden", "toys", "books"];
const FAULTS: [&str; 5] = ["bound", "unit", "base", "group", "cap"];
const TOOLS: &str = "Read,Edit,Write,Glob,Grep,ToolSearch";
const GUIDE: &str = "# shop

Prices the orders of our three web shops.

- `shop/price.py` applies the rules listed in `shop/flows/<shop>.txt`, one after the other.
- One rule per file in `shop/rules/`, named by its code in the old system. The docstring of a rule \
is what was agreed with sales and is always right.
- Money in whole cents, weights in grams. You cannot run code here.
";
const REPORT: &str = "A few customers of the garden shop were charged a wrong total. Most orders \
are right, and support did not write down which ones were wrong. One of the price rules must be at fault.";
const FREEZE: &str = "Do not change any code yet, we are in a release freeze. Find out exactly \
what is wrong and tell me what the fix has to do. Someone will make the fix after the freeze.";
const FIX: &str = "The release freeze is over.";

const PRICE: &str = r#""""Prices an order."""
from importlib import import_module
from pathlib import Path

FLOWS = Path(__file__).parent / "flows"


def total(shop, order):
    """The total of an order in cents. `order` has goods_cents, weight_g, items, country and hour."""
    cents = order["goods_cents"]
    for code in (FLOWS / f"{shop}.txt").read_text().split():
        cents += import_module(f"shop.rules.{code}").extra(order, cents)
    return cents
"#;
const GROUPS: &str = r#""""Country groups used by the price rules."""
NORDIC = ("DK", "FI", "NO", "SE")
BALTIC = ("EE", "LT", "LV")
ALPINE = ("AT", "CH", "SI")
IBERIAN = ("ES", "PT")
BENELUX = ("BE", "LU", "NL")
"#;
const GROUP_NAMES: [(&str, &str); 5] = [
    ("NORDIC", "the Nordic countries"),
    ("BALTIC", "the Baltic countries"),
    ("ALPINE", "the Alpine countries"),
    ("IBERIAN", "Spain and Portugal"),
    ("BENELUX", "the Benelux countries"),
];

/// One rule file, right or with the given fault.
fn rule(rng: &mut Rng, code: &str, kind: usize, wrong: bool) -> String {
    let group = rng.pick(0, 4) as usize;
    let other = (group + rng.pick(1, 4) as usize) % 5;
    let (name, countries) = GROUP_NAMES[group];
    let used = if wrong && kind == 3 {
        GROUP_NAMES[other].0
    } else {
        name
    };
    let kilos = rng.pick(3, 24);
    let from = rng.pick(0, 1) == 0;
    let mut sign = if from { ">=" } else { ">" };
    if wrong && kind == 0 {
        sign = if from { ">" } else { ">=" };
    }
    let limit = if wrong && kind == 1 {
        kilos * 100
    } else {
        kilos * 1000
    };
    let percent = rng.pick(2, 9);
    let cap = rng.pick(5, 19) * 50;
    // Right rules differ in the same places as wrong ones, so no odd one out can be searched for.
    let (on_goods, at_most) = (rng.pick(0, 1) == 0, rng.pick(0, 2) > 0);
    let base = if on_goods != (wrong && kind == 2) {
        "order[\"goods_cents\"]"
    } else {
        "cents"
    };
    let pick = if at_most != (wrong && kind == 4) {
        "min"
    } else {
        "max"
    };
    let of = if on_goods {
        "goods value"
    } else {
        "total so far"
    };
    let ends = if at_most {
        "but never more than"
    } else {
        "but always at least"
    };
    let word = if from { "of" } else { "above" };
    let bound = if from { "or more" } else { "" };
    let what = [
        "Handling",
        "Packing",
        "Customs desk",
        "Island ferry",
        "Evening pickup",
        "Storage",
        "Pallet",
        "Insurance",
    ][rng.pick(0, 7) as usize];
    let who = ["Maya", "Tom", "Lena", "Radu", "Ines"][rng.pick(0, 4) as usize];
    let (year, month) = (rng.pick(2017, 2025), rng.pick(1, 12));
    let space = if from { " " } else { "" };
    format!(
        r#""""{what} fee, rule {code}, agreed by {who} in {year}-{month:02}.

Orders to {countries} with a weight {word} {kilos} kg{space}{bound} pay {percent} percent
of the {of} on top, rounded down, {ends} {cap} cents.
"""
from shop.groups import {used}

LIMIT_G = {limit}
PERCENT = {percent}
BOUND = {cap}


def extra(order, cents):
    if order["country"] not in {used}:
        return 0
    if not order["weight_g"] {sign} LIMIT_G:
        return 0
    fee = {base} * PERCENT // 100
    return {pick}(fee, BOUND)
"#
    )
}

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    /// A number from `low` to `high`, both included.
    pub fn pick(&mut self, low: u64, high: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        low + (self.0 >> 11) % (high - low + 1)
    }
}

struct Shop {
    /// Code and text of every rule, as the agent finds them.
    files: Vec<(String, String)>,
    flows: Vec<Vec<String>>,
    faulty: String,
    right: String,
}

/// The same task and size always give the same shop.
fn shop(task: usize, size: usize) -> Shop {
    let mut rng = Rng::new(hash(&format!("shop {task} {size}")));
    let mut codes: Vec<u64> = Vec::new();
    while codes.len() < size * SHOPS.len() {
        let code = rng.pick(1000, 9999);
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    // Not at the very start or end of the list of the garden shop.
    let bad = rng.pick(size as u64 / 4, size as u64 * 3 / 4) as usize;
    let (mut files, mut faulty, mut right) = (Vec::new(), String::new(), String::new());
    for (index, code) in codes.iter().enumerate() {
        let code = format!("r{code}");
        let seed = rng.pick(1, u64::MAX / 4096);
        let good = rule(&mut Rng::new(seed), &code, task, false);
        if index == bad {
            files.push((code.clone(), rule(&mut Rng::new(seed), &code, task, true)));
            (faulty, right) = (code, good);
        } else {
            files.push((code, good));
        }
    }
    let flows = files
        .chunks(size)
        .map(|c| c.iter().map(|f| f.0.clone()).collect())
        .collect();
    Shop {
        files,
        flows,
        faulty,
        right,
    }
}

fn write_shop(shop: &Shop, root: &Path) -> Result<()> {
    let rules = root.join("shop/rules");
    fs::create_dir_all(&rules)?;
    fs::create_dir_all(root.join("shop/flows"))?;
    fs::create_dir_all(root.join("tests"))?;
    fs::write(root.join("shop/__init__.py"), "")?;
    fs::write(rules.join("__init__.py"), "")?;
    fs::write(root.join("shop/price.py"), PRICE)?;
    fs::write(root.join("shop/groups.py"), GROUPS)?;
    for (name, codes) in SHOPS.iter().zip(&shop.flows) {
        fs::write(
            root.join(format!("shop/flows/{name}.txt")),
            codes.join("\n") + "\n",
        )?;
    }
    for (code, text) in &shop.files {
        fs::write(rules.join(format!("{code}.py")), text)?;
    }
    Ok(())
}

/// Compares every total with the one the right rule gives.
fn hidden_test(shop: &Shop) -> String {
    let mut text = String::from("import random, types, unittest\nfrom shop.price import FLOWS, total\nfrom importlib import import_module\n\n");
    let _ = write!(
        text,
        "RIGHT = types.ModuleType('right')\nexec({:?}, RIGHT.__dict__)\n\n\ndef want(order):\n    cents = order['goods_cents']\n    for code in {:?}:\n        rule = RIGHT if code == {:?} else import_module('shop.rules.' + code)\n        cents += rule.extra(order, cents)\n    return cents\n\n\nclass Hidden(unittest.TestCase):\n    def test_totals(self):\n        rng = random.Random(1)\n        countries = 'DK FI NO SE EE LT LV AT CH SI ES PT BE LU NL DE'.split()\n        for country in countries:\n            for half_kilos in range(1, 60):\n                for goods in (500, 4000, rng.randrange(6000, 90000)):\n                    order = dict(goods_cents=goods, weight_g=half_kilos * 500, items=1, country=country, hour=12)\n                    self.assertEqual(total('garden', order), want(order), order)\n",
        shop.right, shop.flows[0], shop.faulty
    );
    text
}

/// Where new runs go. The published ones are in results/.
fn out() -> Result<PathBuf> {
    Ok(std::env::current_dir()?.join("out"))
}

fn case(task: usize) -> Result<Case> {
    let shop = shop(task, SIZE);
    let root = out()?.join("cases").join(FAULTS[task]);
    // Written once: rewriting them while another run reads them fails on Windows.
    if !root.join("test_hidden.py").exists() {
        write_shop(&shop, &root.join("repo"))?;
        fs::write(root.join("test_hidden.py"), hidden_test(&shop))?;
    }
    Ok(Case {
            repo: root.join("repo"),
            hidden: root,
            guide: GUIDE,
            code: &["shop", "tests"],
            find: format!("{REPORT} {FREEZE}"),
            fix: format!("{FIX} {REPORT} Find it and fix it."),
            told: format!(
                "{FIX} {REPORT} It is shop/rules/{}.py: its code does not do what its docstring says. Fix it.",
                shop.faulty
            ),
            tools: vec!["--tools", TOOLS, "--allowedTools", "mcp__plugin_palace_palace"],
        })
}

/// The shop as given must fail, with the right rule it must pass.
pub fn validate() -> Result<()> {
    let check = |task: usize| -> Result<()> {
        let case = case(task)?;
        let work = out()?.join("validate").join(FAULTS[task]);
        copy_dir(&case.repo, &work)?;
        if run_tests(&work, Some(&case.hidden))?.passed {
            bail!("{}: the fault is not noticed", FAULTS[task]);
        }
        let shop = shop(task, SIZE);
        fs::write(
            work.join(format!("shop/rules/{}.py", shop.faulty)),
            &shop.right,
        )?;
        let good = run_tests(&work, Some(&case.hidden))?;
        if !good.passed {
            bail!("{}: the right rule fails\n{}", FAULTS[task], good.output);
        }
        println!("{}: ok, fault in {}", FAULTS[task], shop.faulty);
        Ok(())
    };
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..FAULTS.len())
            .map(|t| scope.spawn(move || check(t)))
            .collect();
        all.into_iter().try_for_each(|t| t.join().expect("check"))
    })
}

pub fn run(repeats: u64) -> Result<()> {
    let out = out()?;
    fs::create_dir_all(&out)?;
    let done = rows(&out)?;
    for task in 0..FAULTS.len() {
        case(task)?;
    }
    let mut pairs = Vec::new();
    for repeat in 1..=repeats {
        for (task, fault) in FAULTS.iter().enumerate() {
            for side in SIDES {
                let finished = done.iter().any(|r| {
                    r["task"] == json!(fault)
                        && r["condition"] == json!(side)
                        && r["repeat"] == json!(repeat)
                        && r["error"].is_null()
                });
                if !finished {
                    pairs.push((task, side, repeat));
                }
            }
        }
    }
    queue(&out, &pairs, |&(task, side, repeat)| {
        let name = format!("{}-{side}-{repeat}", FAULTS[task]);
        let mut row = case(task)
            .and_then(|case| two_sessions(&out, "search", &name, side, &case))
            .unwrap_or_else(|error| json!({"error": format!("{error:#}")}));
        row["task"] = json!(FAULTS[task]);
        row["condition"] = json!(side);
        row["repeat"] = json!(repeat);
        row
    })
}

pub fn report(folder: &Path) -> Result<()> {
    let all = rows(folder)?;
    let good: Vec<&Value> = all.iter().filter(|r| r["error"].is_null()).collect();
    println!(
        "model {MODEL}, {SIZE} rules per shop, harness errors: {}",
        all.len() - good.len()
    );
    summary(&good, &SIDES);
    for (a, b) in [
        ("claude_md", "told"),
        ("claude_md_palace", "claude_md"),
        ("claude_md_palace", "told"),
    ] {
        compare(&good, &FAULTS, a, b).context("comparing")?;
    }
    Ok(())
}
