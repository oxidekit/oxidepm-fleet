use fleet_store::{
    private::PrivateDir, HandoffChange, HandoffRecord, HandoffState, MailboxLimits, Store,
    StoreSettings,
};
use fleet_types::{AuditHash, AuditKind, Hex, LaneId};

#[test]
fn pending_expired_and_revoked_offers_cannot_be_granted() {
    let temp = tempfile::tempdir().unwrap();
    let home = PrivateDir::create(&temp.path().join("fleet")).unwrap();
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    let offer = HandoffRecord {
        nonce: Hex::new([1; 16]),
        peer: "build".parse().unwrap(),
        digest: AuditHash::new([2; 32]),
        expires_at: 30,
        envelope: b"{}\n".to_vec(),
    };
    let inbox: LaneId = "operator".parse().unwrap();
    assert!(store
        .receive_handoff(&offer, inbox.clone(), 30, MailboxLimits::default())
        .is_err());
    store
        .receive_handoff(&offer, inbox.clone(), 10, MailboxLimits::default())
        .unwrap();
    assert!(store
        .change_handoff(offer.nonce, 10, HandoffChange::Grant)
        .is_err());
    store
        .change_handoff(offer.nonce, 15, HandoffChange::Request("approval"))
        .unwrap();
    assert!(store
        .change_handoff(offer.nonce, 14, HandoffChange::Grant)
        .is_err());
    assert!(store
        .change_handoff(offer.nonce, 30, HandoffChange::Grant)
        .is_err());
    store
        .change_handoff(offer.nonce, 14, HandoffChange::Revoke)
        .unwrap();
    drop(store);
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    assert_eq!(
        store.handoff(offer.nonce).unwrap().state,
        HandoffState::Revoked
    );
    assert!(store
        .receive_handoff(&offer, inbox.clone(), 15, MailboxLimits::default())
        .is_err());
    assert!(store
        .change_handoff(offer.nonce, 16, HandoffChange::Grant)
        .is_err());
    assert_eq!(store.active_inbox(&inbox, 16).unwrap().len(), 1);
    let kinds: Vec<_> = store
        .audit_entries(20)
        .unwrap()
        .iter()
        .map(|row| row.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            AuditKind::MessageSent,
            AuditKind::HandoffReceived,
            AuditKind::HandoffRequested,
            AuditKind::HandoffRevoked,
        ]
    );
    assert_eq!(store.verify_chain().unwrap(), 4);
}
