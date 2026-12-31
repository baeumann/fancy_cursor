//! What the two Twitch add-ons share: credentials and tokens (same files and Windows encryption as the earlier
//! Python add-ons, so an existing sign-in keeps working), the OAuth browser flow and the EventSub WebSocket.

mod api;
mod eventsub;
mod secrets;
mod store;

pub use api::{Endpoints, Error, Session, Subscription, User};
pub use eventsub::{listen, Event};
pub use secrets::read_secret;
pub use store::{app_data_dir, Credentials, TokenFile, Tokens};
