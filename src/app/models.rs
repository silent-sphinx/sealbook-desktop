//! List models for values the screen is handed whole. Lists that change row by
//! row go through `keyed_model`.

use slint::{Model, ModelRc, SharedString, VecModel};

pub fn vec_model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

pub fn strings<S: Into<SharedString>>(items: impl IntoIterator<Item = S>) -> ModelRc<SharedString> {
    vec_model(items.into_iter().map(Into::into).collect())
}

pub fn read_strings(model: &ModelRc<SharedString>) -> Vec<String> {
    model.iter().map(String::from).collect()
}
