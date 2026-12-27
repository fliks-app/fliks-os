//! The order of the first start; a step already satisfied is skipped.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Remote,
    Language,
    /// Phone or remote.
    Choose,
    /// The box's name, which the phone also asks for.
    Name,
    Network,
    /// A server that exists, or this box.
    Place,
    Server,
    SignIn,
    TvApps,
}

#[derive(Clone, Copy, Default)]
pub struct Facts {
    /// Whether setting up from a phone is offered.
    pub phone: bool,
    /// Some way to control the box works.
    pub control: bool,
    pub language: bool,
    pub named: bool,
    pub online: bool,
    /// This box can run a server.
    pub host: bool,
    pub server: bool,
    pub signed_in: bool,
    /// A TV whose apps were never offered was found.
    pub tv: bool,
}

/// The step after `after`; `None` when everything is done.
pub fn next(after: Option<Step>, facts: Facts) -> Option<Step> {
    use Step::*;
    [Remote, Language, Choose, Name, Network, Place, Server, SignIn, TvApps].into_iter().filter(|&s| after.is_none_or(|a| s > a)).find(
        |s| match s {
            Remote => !facts.control,
            Language => !facts.language,
            Choose => facts.phone && !facts.signed_in,
            // A box set up before this step keeps its name.
            Name => !facts.named && !facts.server,
            Network => !facts.online,
            Place => facts.host && !facts.server,
            Server => !facts.server,
            SignIn => !facts.signed_in,
            TvApps => facts.tv,
        },
    )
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
        assert_eq!(order(Facts { phone: true, ..Facts::default() }), [Remote, Language, Choose, Name, Network, Server, SignIn]);
        // A cable and a working remote: straight to the language.
        let wired = Facts { control: true, online: true, ..Facts::default() };
        assert_eq!(order(wired), [Language, Name, Server, SignIn]);
        assert_eq!(order(Facts { named: true, ..wired }), [Language, Server, SignIn], "named from the phone");
        let host = Facts { host: true, ..wired };
        assert_eq!(order(host), [Language, Name, Place, Server, SignIn]);
        assert_eq!(order(Facts { server: true, ..host }), [Language, SignIn]);
        let done = Facts {
            phone: true,
            control: true,
            language: true,
            named: true,
            online: true,
            host: true,
            server: true,
            signed_in: true,
            tv: false,
        };
        assert_eq!(order(done), []);
        assert_eq!(order(Facts { tv: true, ..done }), [TvApps]);
    }
}
