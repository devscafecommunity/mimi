//! What a session remembers of the conversation, kept within the model's context.

use std::collections::VecDeque;

use crate::ai::{AdapterConfig, Exchange};

/// The conversation so far may take one part in this many of the model's context. The
/// rest is for the next question and its answer.
const CONTEXT_PARTS_PER_HISTORY: u32 = 2;

/// The exchanges still remembered, each with the tokens it takes in the model's context.
#[derive(Debug, Default)]
pub struct Conversation {
    remembered: VecDeque<(Exchange, u32)>,
}

impl Conversation {
    /// Tokens a conversation with the first of `adapters` may take before its oldest
    /// exchanges are forgotten.
    pub fn budget(adapters: &[AdapterConfig]) -> u32 {
        adapters.first().map_or(u32::MAX, |primary| {
            primary.context_window() / CONTEXT_PARTS_PER_HISTORY
        })
    }

    /// The remembered exchanges, oldest first, to send along with the next question.
    pub fn history(&self) -> Vec<Exchange> {
        self.remembered
            .iter()
            .map(|(exchange, _)| exchange.clone())
            .collect()
    }

    pub fn len(&self) -> usize {
        self.remembered.len()
    }

    pub fn is_empty(&self) -> bool {
        self.remembered.is_empty()
    }

    /// Tokens the remembered exchanges take, by the server's count.
    pub fn tokens(&self) -> u32 {
        self.remembered.iter().map(|(_, tokens)| tokens).sum()
    }

    /// Remembers an answered question, then forgets the oldest exchanges while the
    /// conversation takes more than `budget` tokens. Returns how many were forgotten.
    ///
    /// `tokens_used` is the server's count for the whole request, history included, so
    /// what it adds to the exchanges already counted is the cost of this one. A server
    /// that reports no usage makes exchanges look free, and then nothing is forgotten.
    pub fn record(&mut self, exchange: Exchange, tokens_used: u32, budget: u32) -> usize {
        let cost = tokens_used.saturating_sub(self.tokens());
        self.remembered.push_back((exchange, cost));

        let before = self.remembered.len();
        // The exchange just made always stays: the next question may refer to it.
        while self.tokens() > budget && self.remembered.len() > 1 {
            self.remembered.pop_front();
        }
        before - self.remembered.len()
    }

    pub fn clear(&mut self) {
        self.remembered.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(number: u32) -> Exchange {
        Exchange {
            user: format!("question {number}"),
            assistant: format!("answer {number}"),
        }
    }

    fn questions(conversation: &Conversation) -> Vec<String> {
        conversation
            .history()
            .into_iter()
            .map(|exchange| exchange.user)
            .collect()
    }

    #[test]
    fn test_history_is_kept_in_the_order_it_happened() {
        let mut conversation = Conversation::default();
        assert!(conversation.is_empty());

        conversation.record(exchange(1), 20, 1000);
        conversation.record(exchange(2), 45, 1000);

        assert_eq!(conversation.history(), [exchange(1), exchange(2)]);
        assert_eq!(conversation.len(), 2);
    }

    #[test]
    fn test_an_exchange_costs_what_it_added_to_the_request() {
        let mut conversation = Conversation::default();

        // The server counts the whole request each time: 20, then 20 + 25.
        conversation.record(exchange(1), 20, 1000);
        conversation.record(exchange(2), 45, 1000);

        assert_eq!(conversation.tokens(), 45);
    }

    #[test]
    fn test_the_oldest_exchanges_are_forgotten_once_the_budget_is_passed() {
        let mut conversation = Conversation::default();

        assert_eq!(conversation.record(exchange(1), 20, 50), 0);
        assert_eq!(conversation.record(exchange(2), 40, 50), 0);
        assert_eq!(conversation.record(exchange(3), 60, 50), 1);

        assert_eq!(questions(&conversation), ["question 2", "question 3"]);
        assert_eq!(conversation.tokens(), 40);
    }

    #[test]
    fn test_costs_stay_right_after_forgetting() {
        let mut conversation = Conversation::default();
        conversation.record(exchange(1), 20, 50);
        conversation.record(exchange(2), 40, 50);
        conversation.record(exchange(3), 60, 50);

        // The next request carries exchanges 2 and 3 (40 tokens) plus 15 new ones.
        assert_eq!(conversation.record(exchange(4), 55, 50), 1);

        assert_eq!(questions(&conversation), ["question 3", "question 4"]);
        assert_eq!(conversation.tokens(), 35);
    }

    #[test]
    fn test_one_exchange_larger_than_the_budget_is_still_remembered() {
        let mut conversation = Conversation::default();

        assert_eq!(conversation.record(exchange(1), 500, 50), 0);

        assert_eq!(conversation.len(), 1);
    }

    #[test]
    fn test_a_long_answer_can_push_out_several_exchanges_at_once() {
        let mut conversation = Conversation::default();
        conversation.record(exchange(1), 10, 50);
        conversation.record(exchange(2), 20, 50);
        conversation.record(exchange(3), 30, 50);

        assert_eq!(conversation.record(exchange(4), 75, 50), 3);

        assert_eq!(questions(&conversation), ["question 4"]);
    }

    #[test]
    fn test_without_usage_from_the_server_nothing_is_forgotten() {
        let mut conversation = Conversation::default();

        let forgotten: usize = (1..=10)
            .map(|number| conversation.record(exchange(number), 0, 50))
            .sum();

        assert_eq!(forgotten, 0);
        assert_eq!(conversation.len(), 10);
    }

    #[test]
    fn test_clear_forgets_everything() {
        let mut conversation = Conversation::default();
        conversation.record(exchange(1), 20, 50);

        conversation.clear();

        assert!(conversation.is_empty());
        assert_eq!(conversation.tokens(), 0);
    }
}
