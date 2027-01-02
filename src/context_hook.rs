//! rig `AgentHook`：每次模型调用前按上下文预算裁剪本轮较早的工具历史，并用
//! 模型回报的 `usage.input_tokens` 校准估算因子。

use crate::context::{
    count_images, estimate_request, tool_omission_block, trim_tool_history, ContextMeter, TokenBudget,
};
use rig_agent::agent::{
    AgentHook, CompletionCallAction, CompletionCallEvent, HookContext, ModelTurnAction,
    ModelTurnFinished, RequestPatch,
};
use std::future::Future;
use std::sync::{Arc, Mutex};

struct HookState {
    omitted: Vec<String>,
}

pub struct ContextHook {
    preamble: String,
    meter: Arc<ContextMeter>,
    budget: TokenBudget,
    state: Mutex<HookState>,
}

impl ContextHook {
    pub fn new(preamble: impl Into<String>, meter: Arc<ContextMeter>, budget: TokenBudget) -> Self {
        Self {
            preamble: preamble.into(),
            meter,
            budget,
            state: Mutex::new(HookState { omitted: Vec::new() }),
        }
    }
}

impl AgentHook for ContextHook {
    fn on_completion_call(
        &self,
        _ctx: &HookContext,
        event: CompletionCallEvent<'_>,
    ) -> impl Future<Output = CompletionCallAction> + Send {
        let images = count_images(event.history, event.prompt);
        let factor = self.meter.factor_milli();
        let trim = trim_tool_history(
            event.history,
            &self.preamble,
            event.prompt,
            images,
            &self.budget,
            factor,
        );
        let mut preamble = self.preamble.clone();
        if !trim.omitted.is_empty() {
            if let Ok(mut state) = self.state.lock() {
                for line in &trim.omitted {
                    if !state.omitted.contains(line) {
                        state.omitted.push(line.clone());
                    }
                }
                let block = tool_omission_block(&state.omitted);
                if !block.is_empty() {
                    preamble = format!("{}\n\n{block}", self.preamble);
                }
            }
        }
        let raw = estimate_request(&preamble, &trim.history, event.prompt, images);
        self.meter.record_estimate(event.turn, raw);
        let patch = trim.changed.then(|| RequestPatch::new().preamble(preamble).history(trim.history));
        async move {
            match patch {
                Some(patch) => CompletionCallAction::patch(patch),
                None => CompletionCallAction::Continue,
            }
        }
    }

    fn on_model_turn_finished(
        &self,
        _ctx: &HookContext,
        event: ModelTurnFinished<'_>,
    ) -> impl Future<Output = ModelTurnAction> + Send {
        self.meter.observe(event.turn, event.usage.input_tokens);
        async { ModelTurnAction::Continue }
    }
}
