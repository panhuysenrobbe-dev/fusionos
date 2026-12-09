pub type IntentCallback = fn(Option<Intent>, u64);

pub trait ModelProvider {
    fn parse_intent(&self, prompt: &str) -> Option<Intent>;

    fn request_intent(
        &self,
        prompt: String,
        on_complete: IntentCallback,
        cookie: u64,
    ) -> Result<(), ProviderError> {
        on_complete(self.parse_intent(&prompt), cookie);
        Ok(())
    }
}