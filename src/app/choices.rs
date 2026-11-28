//! The searching behind every [`ChoiceMenu`], which Slint cannot do itself.

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::{AppWindow, Choice, ChoiceFilter};

fn matching(choices: &[Choice], typed: &str) -> Vec<Choice> {
    let needle = typed.trim().to_lowercase();
    choices
        .iter()
        .filter(|choice| choice.label.to_lowercase().contains(&needle))
        .cloned()
        .collect()
}

fn named(choices: &[Choice], typed: &str) -> bool {
    let wanted = typed.trim().to_lowercase();
    choices
        .iter()
        .any(|choice| choice.label.to_lowercase().trim_start_matches('#') == wanted)
}

pub fn wire(ui: &AppWindow) {
    let filter = ui.global::<ChoiceFilter>();
    filter.on_filter(|choices, typed| {
        if typed.trim().is_empty() {
            return choices;
        }
        let all: Vec<Choice> = choices.iter().collect();
        ModelRc::new(VecModel::from(matching(&all, &typed)))
    });
    filter.on_has(|choices, typed| named(&choices.iter().collect::<Vec<_>>(), &typed));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(label: &str) -> Choice {
        Choice {
            label: label.into(),
            ..Default::default()
        }
    }

    #[test]
    fn typing_narrows_by_name_whatever_the_case() {
        let all = [choice("Reading"), choice("Work"), choice("#reference")];
        let found: Vec<_> = matching(&all, " RE")
            .into_iter()
            .map(|choice| choice.label.to_string())
            .collect();
        assert_eq!(found, ["Reading", "#reference"]);
    }

    #[test]
    fn a_name_already_listed_is_not_offered_again() {
        let all = [choice("Work"), choice("#reading")];
        assert!(named(&all, "work"));
        assert!(named(&all, "Reading"));
        assert!(!named(&all, "Wor"));
    }
}
