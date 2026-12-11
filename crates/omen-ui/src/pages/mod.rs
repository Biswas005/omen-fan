pub mod about;
pub mod dashboard;
pub mod fans;
pub mod graphics;
pub mod lighting;
pub mod power;
pub mod tuning;

use omen_core::Snapshot;

/// Platform profiles offered by the firmware, with Eco listed once even when
/// the driver offers it under two names ("low-power" and "cool").
pub fn platform_choices(s: &Snapshot) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    for m in &s.state.capabilities.platform_modes {
        let label = omen_core::platform_label(&m.key);
        if label == "Eco" && out.iter().any(|(_, l)| *l == "Eco") {
            continue;
        }
        out.push((m.key.clone(), label));
    }
    let order = |l: &str| match l {
        "Eco" => 0,
        "Balanced" => 1,
        "Balanced+" => 2,
        "Performance" => 3,
        _ => 4,
    };
    out.sort_by_key(|(_, l)| order(l));
    out
}

/// Index of `key` in `choices`, treating all Eco names as the same.
pub fn choice_index(choices: &[(String, &'static str)], key: Option<&str>) -> Option<usize> {
    let key = key?;
    choices
        .iter()
        .position(|(k, _)| k == key)
        .or_else(|| choices.iter().position(|(_, l)| *l == omen_core::platform_label(key) && *l == "Eco"))
}
