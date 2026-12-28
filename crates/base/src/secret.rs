// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What nobody else may see, such as a password.

use std::fmt::{Debug, Formatter, Result};

use crate::base64;

/// A password, a PIN or the like. It can't be printed, so it never gets into a message, a log or the live output by accident. It leaves here only
/// through `bare` and `word`: a search for them finds every place where one is used.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: &str) -> Secret {
        Secret(text.into())
    }

    /// From an action for the admin helper, where it stands as `word`.
    pub fn from_word(word: &str) -> Option<Secret> {
        String::from_utf8(base64::decode(word)?).ok().map(Secret)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The text itself, for the one that has to have it. That goes over a pipe: everybody on the PC can see the words of a command.
    pub fn bare(&self) -> &str {
        &self.0
    }

    /// For an action for the admin helper, which goes over a pipe and is never shown.
    pub fn word(&self) -> String {
        base64::encode(self.0.as_bytes())
    }
}

impl Debug for Secret {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        f.write_str("a secret")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_never_printed() {
        let secret = Secret::new("correct horse ß");
        assert_eq!(format!("{secret:?} {:?} {:#?}", Some(&secret), [&secret]), "a secret Some(a secret) [\n    a secret,\n]");
        assert_eq!(secret.bare(), "correct horse ß");
        assert!(!secret.is_empty() && Secret::default().is_empty() && secret != Secret::default());
    }

    #[test]
    fn it_comes_back_from_its_word() {
        for text in ["", "a", "correct horse ß", "a\nb"] {
            assert_eq!(Secret::from_word(&Secret::new(text).word()), Some(Secret::new(text)));
        }
        assert_eq!((Secret::from_word("not base64"), Secret::from_word("/w==")), (None, None));
    }
}
