// Keep guide snippets in the normal doctest suite without rendering them in the API docs.
#[doc = include_str!("../README.md")]
mod readme {}

#[doc = include_str!("../book/src/introduction.md")]
mod introduction {}

#[doc = include_str!("../book/src/getting-started.md")]
mod getting_started {}

#[doc = include_str!("../book/src/expand-and-filter.md")]
mod expand_and_filter {}

#[doc = include_str!("../book/src/evaluate-conditions.md")]
mod evaluate_conditions {}

#[doc = include_str!("../book/src/error-handling.md")]
mod error_handling {}

#[doc = include_str!("../skills/use-syn-cfg-attr/SKILL.md")]
mod consumer_skill {}
