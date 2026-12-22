// REQ-ATT-23, D179: answering an invite and adding one to a calendar take a human caller,
// which fini-mcp cannot make; an agent's caller is refused by the compiler.
use fini_provider::calendar::{CalendarApi, NewEvent, Response};

async fn attempt(calendar: &dyn CalendarApi, agent: &fini_core::AgentCaller, event: &NewEvent) {
    let _ = calendar.answer(agent, "event", "me@example.com", Response::Accepted).await;
    let _ = calendar.import(agent, event).await;
}

fn main() {}
