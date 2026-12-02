//! Step sinks.

use std::sync::Mutex;

use async_trait::async_trait;

use crate::types::Step;

#[async_trait]
pub trait StepSink: Send + Sync {
    async fn emit(&self, step: Step);
}

/// Records every step in order.
#[derive(Debug, Default)]
pub struct CollectSteps {
    steps: Mutex<Vec<Step>>,
}

impl CollectSteps {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn steps(&self) -> Vec<Step> {
        self.steps.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl StepSink for CollectSteps {
    async fn emit(&self, step: Step) {
        self.steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(step);
    }
}

/// Drops every step.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSteps;

#[async_trait]
impl StepSink for NoSteps {
    async fn emit(&self, _step: Step) {}
}
