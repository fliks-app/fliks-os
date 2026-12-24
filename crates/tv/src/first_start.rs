//! The order of the first start; a step already satisfied is skipped.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    /// Phone or remote.
    Choose,
    Remote,
    Language,
    Network,
    /// A server that exists, or this box.
    Place,
    Server,
    SignIn,
}

#[derive(Clone, Copy, Default)]
pub struct Facts {
    /// Whether setting up from a phone is offered.
    pub phone: bool,
    /// Some way to control the box works.
    pub control: bool,
    pub language: bool,
    pub online: bool,
    /// This box can run a server.
    pub host: bool,
    pub server: bool,
    pub signed_in: bool,
}

/// The step after `after`; `None` when everything is done.
pub fn next(after: Option<Step>, facts: Facts) -> Option<Step> {
    use Step::*;
    [Choose, Remote, Language, Network, Place, Server, SignIn].into_iter().filter(|&s| after.is_none_or(|a| s > a)).find(|s| match s {
        Choose => facts.phone && !facts.signed_in,
        Remote => !facts.control,
        Language => !facts.language,
        Network => !facts.online,
        Place => facts.host && !facts.server,
        Server => !facts.server,
        SignIn => !facts.signed_in,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(facts: Facts) -> Vec<Step> {
        std::iter::successors(next(None, facts), |&s| next(Some(s), facts)).collect()
    }

    #[test]
    fn satisfied_steps_are_skipped() {
        use Step::*;
        assert_eq!(order(Facts { phone: true, ..Facts::default() }), [Choose, Remote, Language, Network, Server, SignIn]);
        // A cable and a working remote: straight to the language.
        let wired = Facts { control: true, online: true, ..Facts::default() };
        assert_eq!(order(wired), [Language, Server, SignIn]);
        let host = Facts { host: true, ..wired };
        assert_eq!(order(host), [Language, Place, Server, SignIn]);
        assert_eq!(order(Facts { server: true, ..host }), [Language, SignIn]);
        let done = Facts { phone: true, control: true, language: true, online: true, host: true, server: true, signed_in: true };
        assert_eq!(order(done), []);
    }
}
