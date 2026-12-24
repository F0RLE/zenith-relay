use super::*;

macro_rules! check_pair {
    ($name:ident, $client:ident, $supplier:ident) => {
        mod $name {
            use super::*;

            #[tokio::test]
            #[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
            async fn qualification_tools_and_settlement() {
                run($client, $supplier, Scenario::Tools).await;
            }

            #[tokio::test]
            #[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
            async fn eof_keeps_confirmed_usage() {
                run($client, $supplier, Scenario::Eof).await;
            }

            #[tokio::test]
            #[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
            async fn worker_loss_reconciles_without_replay() {
                run($client, $supplier, Scenario::WorkerLoss).await;
            }
        }
    };
}

check_pair!(chat_to_responses, ChatCompletions, Responses);
check_pair!(messages_to_chat, Messages, ChatCompletions);
check_pair!(messages_to_gemini, Messages, Gemini);
check_pair!(gemini_to_responses, Gemini, Responses);
check_pair!(gemini_to_chat, Gemini, ChatCompletions);
check_pair!(gemini_to_messages, Gemini, Messages);
check_pair!(responses_to_ultra, Responses, GeminiInteractions);
check_pair!(chat_to_ultra, ChatCompletions, GeminiInteractions);
check_pair!(messages_to_ultra, Messages, GeminiInteractions);
check_pair!(gemini_to_ultra, Gemini, GeminiInteractions);
check_pair!(interactions_to_responses, GeminiInteractions, Responses);
check_pair!(interactions_to_chat, GeminiInteractions, ChatCompletions);
check_pair!(interactions_to_messages, GeminiInteractions, Messages);
check_pair!(interactions_to_gemini, GeminiInteractions, Gemini);
