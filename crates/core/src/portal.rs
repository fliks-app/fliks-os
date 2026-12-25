//! Whether a sign-in page stands in front of the internet. Nothing secret is sent.

use std::time::Duration;

/// Answers 200 with a fixed line: anything else in its place is a sign-in page.
pub const CHECK: &str = "http://nmcheck.gnome.org/check_network_status.txt";

/// Whether the network answers for the internet with its own page, as a hotel's or a guest's does.
pub fn sign_in_page() -> bool {
    intercepted(CHECK)
}

/// No answer at all is not a sign-in page: the check server may be the one away.
fn intercepted(url: &str) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into();
    let Ok(mut answer) = agent.get(url).call() else { return false };
    match answer.status().as_u16() {
        200 => answer.body_mut().read_to_string().is_ok_and(|body| !body.starts_with("NetworkManager is online")),
        300..400 | 511 => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::serve;

    #[test]
    fn only_a_page_in_the_way_is_a_sign_in_page() {
        let answers = |status: u16, body: &'static str| intercepted(&serve(move |_, _, _| (status, body.into())));
        assert!(answers(200, "<html>Welcome</html>") && answers(302, "") && answers(511, ""));
        assert!(!answers(200, "NetworkManager is online\n") && !answers(503, "") && !answers(404, ""));
        assert!(!intercepted("http://127.0.0.1:9/"));
    }
}
