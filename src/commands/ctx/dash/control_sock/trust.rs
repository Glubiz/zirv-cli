//! The owner's decision to grant class A to a peer, as a pure function of facts the caller read.

/// What the owner learned about the peer. Every field is a positive fact: an unreadable one is
/// `None` or `false`, never assumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::commands::ctx::dash) struct Facts {
    pub peer_uid: Option<u32>,
    pub own_uid: Option<u32>,
    pub peer_pid: Option<u32>,
    /// The peer echoed the nonce it got from this dashboard's own web port, in time.
    pub echo_ok: bool,
    /// The peer's process ancestry has no agent edge and no registry child pid.
    pub ancestry_clean: bool,
    pub peer_same_exe: bool,
    /// The peer's start stamp is the same before and after the checks (no recycled pid).
    pub same_start: bool,
}

/// `Ok` only when every fact holds; otherwise the first reason, in a fixed order.
pub(in crate::commands::ctx::dash) fn decide(facts: &Facts) -> Result<(), &'static str> {
    match (facts.peer_uid, facts.own_uid) {
        (Some(peer), Some(own)) if peer == own => {}
        _ => return Err("another or unknown user"),
    }
    if facts.peer_pid.is_none() {
        return Err("unknown peer process");
    }
    if !facts.echo_ok {
        return Err("the peer does not serve this dashboard's web port");
    }
    if !facts.ancestry_clean {
        return Err("the peer runs under an agent");
    }
    if !facts.peer_same_exe {
        return Err("the peer is not this dashboard's own zirv binary");
    }
    if !facts.same_start {
        return Err("the peer process changed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_true() -> Facts {
        Facts {
            peer_uid: Some(501),
            own_uid: Some(501),
            peer_pid: Some(77),
            echo_ok: true,
            ancestry_clean: true,
            peer_same_exe: true,
            same_start: true,
        }
    }

    #[test]
    fn another_uid_is_refused() {
        assert_eq!(decide(&all_true()), Ok(()));
        let refused = |facts: Facts| assert!(decide(&facts).is_err(), "{facts:?}");
        refused(Facts {
            peer_uid: Some(502),
            ..all_true()
        });
        refused(Facts {
            peer_uid: None,
            ..all_true()
        });
        refused(Facts {
            own_uid: None,
            ..all_true()
        });
        refused(Facts {
            peer_pid: None,
            ..all_true()
        });
        refused(Facts {
            echo_ok: false,
            ..all_true()
        });
        refused(Facts {
            ancestry_clean: false,
            ..all_true()
        });
        refused(Facts {
            peer_same_exe: false,
            ..all_true()
        });
        refused(Facts {
            same_start: false,
            ..all_true()
        });
    }
}
