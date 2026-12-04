use fleet_types::{MergeProposal, ProposalId};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::{Result, Store, StoreError};

#[derive(serde::Serialize)]
pub struct StoredProposal {
    pub id: ProposalId,
    pub proposal: MergeProposal,
}

impl Store {
    pub fn recent_merge_proposals(&self, limit: usize) -> Result<Vec<StoredProposal>> {
        let mut statement = self
            .connection
            .prepare("SELECT id, payload FROM merge_proposals ORDER BY rowid DESC LIMIT ?1")?;
        let mut rows = statement.query([limit.min(256)])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let id = ProposalId::new(row.get(0)?);
            let payload: Vec<u8> = row.get(1)?;
            let proposal = decode_proposal(id, &payload)?;
            records.push(StoredProposal { id, proposal });
        }
        Ok(records)
    }

    /// Replaying an unchanged proposal returns the same identifier.
    pub fn record_merge_proposal(&self, proposal: &MergeProposal) -> Result<ProposalId> {
        let payload = serde_json::to_vec(proposal).map_err(|_| StoreError::InvalidRecord)?;
        let id = proposal_id(&payload);
        self.connection.execute(
            "INSERT INTO merge_proposals (id, payload) VALUES (?1, ?2) ON CONFLICT(id) DO NOTHING",
            params![id.as_bytes().as_slice(), payload],
        )?;
        Ok(id)
    }

    pub fn merge_proposal(&self, id: ProposalId) -> Result<Option<MergeProposal>> {
        let payload = self
            .connection
            .query_row(
                "SELECT payload FROM merge_proposals WHERE id = ?1",
                [id.as_bytes().as_slice()],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()?;
        payload
            .map(|payload| decode_proposal(id, &payload))
            .transpose()
    }
}

fn decode_proposal(id: ProposalId, payload: &[u8]) -> Result<MergeProposal> {
    if proposal_id(payload) != id {
        return Err(StoreError::InvalidRecord);
    }
    serde_json::from_slice(payload).map_err(|_| StoreError::InvalidRecord)
}

fn proposal_id(payload: &[u8]) -> ProposalId {
    ProposalId::new(Sha256::digest(payload).into())
}
