use std::collections::HashMap;
use std::fmt;
use std::pin::Pin;

use laravel::container::{Inject, Registrar};

use crate::agi::Agi;

type HandlerFuture = Pin<Box<dyn Future<Output = laravel::Result<()>> + Send>>;
type BoxedHandler = Box<dyn Fn(Agi) -> HandlerFuture + Send + Sync>;

/// An async function that handles a call.
///
/// It takes the [`Agi`] session and up to six services as `Inject<T>`, and returns
/// `laravel::Result<()>`.
pub trait AgiHandler<Args>: Send + Sync + 'static {
    /// Resolve the handler's services, then handle the call.
    fn call(&self, agi: Agi) -> impl Future<Output = laravel::Result<()>> + Send;
}

macro_rules! handler {
    ($($service:ident),*) => {
        impl<H, F, $($service,)*> AgiHandler<($(Inject<$service>,)*)> for H
        where
            H: Fn(Agi, $(Inject<$service>),*) -> F + Send + Sync + 'static,
            F: Future<Output = laravel::Result<()>> + Send,
            $($service: ?Sized + Send + Sync + 'static,)*
        {
            async fn call(&self, agi: Agi) -> laravel::Result<()> {
                self(agi, $(laravel::resolve::<$service>().await?),*).await
            }
        }
    };
}

handler!();
handler!(A);
handler!(A, B);
handler!(A, B, C);
handler!(A, B, C, D);
handler!(A, B, C, D, E);
handler!(A, B, C, D, E, G);

/// Maps the script names that Asterisk asks for to their handlers.
#[derive(Default)]
pub struct AgiRouter {
    scripts: HashMap<String, BoxedHandler>,
}

impl AgiRouter {
    /// Set the handler for a script name, such as `ivr/menu` for `agi://host/ivr/menu`.
    pub fn script<Args, H: AgiHandler<Args>>(&mut self, name: &str, handler: H) -> &mut Self {
        let handler = std::sync::Arc::new(handler);
        let boxed: BoxedHandler = Box::new(move |agi| {
            let handler = std::sync::Arc::clone(&handler);
            Box::pin(async move { handler.call(agi).await })
        });
        self.scripts.insert(name.trim_matches('/').to_owned(), boxed);
        self
    }

    /// Run the handler for a script name.
    ///
    /// # Errors
    ///
    /// Fails with [`ScriptNotFound`], when a service can't be built, or when the handler fails.
    pub async fn dispatch(&self, name: &str, agi: Agi) -> laravel::Result<()> {
        match self.scripts.get(name.trim_matches('/')) {
            Some(handler) => handler(agi).await,
            None => Err(ScriptNotFound(name.to_owned()).into()),
        }
    }
}

impl fmt::Debug for AgiRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgiRouter").field("scripts", &self.scripts.keys()).finish()
    }
}

/// Asterisk asked for a script that has no handler.
#[derive(Debug, thiserror::Error)]
#[error("no AGI handler is registered for the script `{0}`")]
pub struct ScriptNotFound(pub String);

/// Adds `app.agi()` to the registrar that `with_services` and service providers receive.
pub trait RegistersAgi {
    /// The router to add AGI scripts to.
    fn agi(&mut self) -> &mut AgiRouter;
}

impl RegistersAgi for Registrar {
    fn agi(&mut self) -> &mut AgiRouter {
        self.builder()
    }
}
