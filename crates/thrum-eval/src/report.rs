//! A human-readable review document.
use crate::baseline::Comparison;
use crate::run::ScenarioResult;
use std::fmt::Write;

fn timeline(behavior: &serde_json::Value) -> String {
    let Some(items) = behavior.get("timeline").and_then(|t| t.as_array()) else {
        return "(no timeline recorded)".to_string();
    };
    let parts: Vec<String> = items
        .iter()
        .filter_map(|e| {
            let tick = e.get(0)?.as_u64()?;
            let id = e.get(1)?.as_str()?;
            Some(format!("{:.1} s {id}", tick as f32 / thrum_sim::TICKS_PER_SECOND as f32))
        })
        .collect();
    if parts.is_empty() {
        "(no timeline recorded)".to_string()
    } else {
        parts.join(" -> ")
    }
}

/// (metric name, unit, decimals)
const KEY_METRICS: [(&str, &str, usize); 14] = [
    ("foot_slide_max", "m per tick", 5),
    ("penetration_max", "m", 5),
    ("unreached_fraction", "fraction", 3),
    ("limit_excess_max", "rad", 4),
    ("joint_speed_p99", "rad/s", 2),
    ("joint_accel_p99", "rad/s^2", 1),
    ("joint_accel_max", "rad/s^2", 1),
    ("discontinuities", "ticks", 0),
    ("balance_margin_min", "m", 4),
    ("unbalanced_fraction", "fraction", 3),
    ("body_jerk_max", "m/s^3", 1),
    ("wasted_motion", "ratio", 2),
    ("idle_com_speed_rms", "m/s", 4),
    ("idle_repetition", "0..1", 2),
];

pub fn markdown(results: &[ScenarioResult], comparisons: &[Comparison]) -> String {
    let mut s = String::new();
    let comp = |id: &str| comparisons.iter().find(|c| c.scenario == id);

    let _ = writeln!(s, "# Thrum evaluation report\n");
    let _ = writeln!(
        s,
        "Scores are automated proxies for measurable defects. They do not show that motion looks alive; see the human review section at the end.\n"
    );
    let _ = writeln!(s, "## Summary\n");
    let _ = writeln!(s, "| Scenario | Creature | Result | Overall score | Regressions |");
    let _ = writeln!(s, "|---|---|---|---|---|");
    for r in results {
        let overall = if r.actors.is_empty() { 0.0 } else { r.actors.iter().map(|a| a.scores.overall).sum::<f32>() / r.actors.len() as f32 };
        let regress = match comp(&r.scenario) {
            Some(c) => format!("{}", c.regressions.len() + c.expectation_regressions.len()),
            None => "no baseline".to_string(),
        };
        let _ = writeln!(s, "| {} | {} | {} | {:.0} | {} |", r.scenario, r.creature, if r.passed { "pass" } else { "FAIL" }, overall, regress);
    }

    for r in results {
        let _ = writeln!(s, "\n## {}\n", r.scenario);
        let _ = writeln!(
            s,
            "Creature `{}`, {} ticks, final state hash `{}`, deterministic: {}.\n",
            r.creature,
            r.ticks,
            r.final_hash,
            match r.deterministic {
                Some(true) => "yes",
                Some(false) => "NO",
                None => "not checked",
            }
        );

        let _ = writeln!(s, "### Expectations\n");
        if r.expectations.is_empty() {
            let _ = writeln!(s, "None asserted; behaviour is reported only.");
        }
        for e in &r.expectations {
            let _ = writeln!(s, "- [{}] {:?}: {}", if e.passed { "pass" } else { "FAIL" }, e.expectation, e.detail);
        }

        let _ = writeln!(s, "\n### Intent timeline\n");
        for a in &r.actors {
            let _ = writeln!(s, "- `{}`: {}", a.id, timeline(&a.behavior));
        }

        let _ = writeln!(s, "\n### Key metrics\n");
        for a in &r.actors {
            let _ = writeln!(
                s,
                "`{}` (revision `{}`), overall {:.0}: locomotion {:.0}, contact {:.0}, continuity {:.0}, consistency {:.0}, idle liveliness {:.0}.\n",
                a.id,
                a.revision,
                a.scores.overall,
                a.scores.locomotion_stability,
                a.scores.contact_quality,
                a.scores.animation_continuity,
                a.scores.behavioral_consistency,
                a.scores.idle_liveliness
            );
            let _ = writeln!(s, "| Metric | Value | Unit |\n|---|---|---|");
            for (name, unit, dp) in KEY_METRICS {
                if let Some(v) = a.metrics.get(name) {
                    let _ = writeln!(s, "| {name} | {v:.dp$} | {unit} |");
                }
            }
            let _ = writeln!(s, "| steps | {} | count |", a.metrics.steps);
            let _ = writeln!(s, "| blinks_per_minute | {:.1} | per minute |", a.metrics.blinks_per_minute);
            match a.metrics.gaze_error_mean {
                Some(g) => {
                    let _ = writeln!(s, "| gaze_error_mean | {g:.3} | rad |");
                }
                None => {
                    let _ = writeln!(s, "| gaze_error_mean | not measured | rad |");
                }
            }
            let _ = writeln!(s);
        }

        let _ = writeln!(s, "### Changes against baseline\n");
        match comp(&r.scenario) {
            None => {
                let _ = writeln!(s, "No baseline compared.");
            }
            Some(c) => {
                if c.regressions.is_empty() && c.expectation_regressions.is_empty() {
                    let _ = writeln!(s, "No regressions.");
                }
                for m in &c.regressions {
                    let _ = writeln!(s, "- REGRESSION `{}` {}: {:.5} -> {:.5} ({:+.5})", m.actor, m.metric, m.baseline, m.current, m.delta);
                }
                for e in &c.expectation_regressions {
                    let _ = writeln!(s, "- REGRESSION expectation {e}");
                }
                for m in &c.improvements {
                    let _ = writeln!(s, "- improvement `{}` {}: {:.5} -> {:.5} ({:+.5})", m.actor, m.metric, m.baseline, m.current, m.delta);
                }
                if c.hash_changed {
                    let _ = writeln!(s, "- final state hash changed from the baseline.");
                }
            }
        }
    }

    let _ = writeln!(s, "\n## Human review\n");
    let _ = writeln!(s, "An automated score cannot judge the following. A person fills in each item per scenario after watching the rendered output.\n");
    let items = [
        "Appeal: does the creature look pleasant and alive to watch?",
        "Readability of intent: can a viewer tell what it wants and why it changed its mind?",
        "Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?",
        "Idle behaviour: does stillness feel alive rather than frozen or looping?",
        "Personality: do differently configured creatures read as different characters?",
    ];
    for r in results {
        let _ = writeln!(s, "### {}\n", r.scenario);
        for i in items {
            let _ = writeln!(s, "- [ ] {i}");
        }
        let _ = writeln!(s, "- Reviewer notes:\n");
    }
    s
}
