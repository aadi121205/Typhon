//! Reading and writing plans, on a worker thread.
use crate::model::{compare, kind_name, Difference};
use std::sync::atomic::{AtomicBool, Ordering};
use typhon_core::{Error, PlanKind, Vehicle};
use typhon_plan::{commands, MissionItem};

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub text: String,
    pub done: u64,
    pub total: u64,
}

pub enum Written {
    /// Everything came back as sent.
    Verified,
    Differs(Vec<Difference>),
    /// Accepted, but reading back failed.
    Unverified(String),
}

fn step(progress: &dyn Fn(Step), cancel: &AtomicBool, text: &str, done: u64, total: u64) -> bool {
    progress(Step { text: text.into(), done, total });
    !cancel.load(Ordering::Relaxed)
}

pub fn read(v: &Vehicle, k: PlanKind, cancel: &AtomicBool, progress: &dyn Fn(Step)) -> Result<Vec<MissionItem>, String> {
    let text = format!("Reading {}", kind_name(k));
    step(progress, cancel, &text, 0, 0);
    let items = v.download_plan(k, &mut |a, b| step(progress, cancel, &text, a, b)).map_err(|e| match e {
        Error::Cancelled => format!("{text} cancelled. The plan here is unchanged."),
        e => format!("{text} failed: {e}. The plan here is unchanged."),
    })?;
    Ok(if k == PlanKind::Mission && items.len() < 2 { vec![] } else { items })
}

/// Sends the items, then reads them back and compares. After an error the vehicle may hold a part of the plan.
pub fn write(
    v: &Vehicle, k: PlanKind, items: &[MissionItem], class: commands::Vehicle, cancel: &AtomicBool, progress: &dyn Fn(Step),
) -> Result<Written, String> {
    let text = format!("Writing {}", kind_name(k));
    step(progress, cancel, &text, 0, items.len() as u64);
    v.upload_plan(k, items, &mut |a, b| step(progress, cancel, &text, a, b)).map_err(|e| {
        let what = if matches!(e, Error::Cancelled) { format!("{text} cancelled") } else { format!("{text} failed: {e}") };
        format!("{what}. The vehicle may now hold an incomplete plan: write again before flying.")
    })?;
    let text = format!("Checking {}", kind_name(k));
    step(progress, cancel, &text, 0, items.len() as u64);
    Ok(match v.download_plan(k, &mut |a, b| step(progress, cancel, &text, a, b)) {
        Err(Error::Cancelled) => Written::Unverified("cancelled".into()),
        Err(e) => Written::Unverified(e.to_string()),
        Ok(back) => {
            let back = if k == PlanKind::Mission && back.len() < 2 { vec![] } else { back };
            let d = compare(k, items, &back, class);
            if d.is_empty() { Written::Verified } else { Written::Differs(d) }
        }
    })
}
