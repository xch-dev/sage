use serde::de::DeserializeOwned;

use crate::MethodError;

/// A call's arguments, as the caller's JSON.
#[derive(Debug, Clone, Copy)]
pub struct MethodParams<'a>(Option<&'a str>);

impl<'a> MethodParams<'a> {
    pub fn new(json: Option<&'a str>) -> Self {
        Self(json)
    }

    pub(crate) fn required<T: DeserializeOwned>(self, method: &str) -> Result<T, MethodError> {
        let Some(json) = self.0 else {
            return Err(MethodError::invalid_request(format!(
                "{method} requires params"
            )));
        };
        serde_json::from_str(json).map_err(|err| {
            MethodError::invalid_request(format!("Failed to decode {method} params: {err}"))
        })
    }

    pub(crate) fn optional<T: DeserializeOwned + Default>(
        self,
        method: &str,
    ) -> Result<T, MethodError> {
        if self.0.is_none() {
            return Ok(T::default());
        }
        self.required(method)
    }
}
