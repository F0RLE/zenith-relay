//! Rebuild closed groups independently of the source database, in micro-USD.
use super::{INVALID, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Operation {
    pub id: Uuid,
    pub refunded_payment: Option<Uuid>,
    entries: Vec<Entry>,
}

impl Operation {
    pub fn is_payment(&self) -> bool {
        matches!(&self.entries[..], [entry] if entry.kind == "payment_credit")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: Uuid,
    kind: String,
    posted_us: i64,
    lines: Vec<Line>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    sequence: u8,
    account: Uuid,
    kind: String,
    amount: i64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Totals {
    pub operations: u64,
    pub entries: u64,
    pub postings: u64,
    pub debits: i128,
    pub credits: i128,
}

impl Totals {
    pub fn balance(&self) -> i128 {
        self.credits - self.debits
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Wallet {
    pub revision: i64,
    pub available: i64,
    pub reserved: i64,
    pub refund_reserved: i64,
    pub open_holds: u64,
    pub open_postings: u64,
    pub entries: i64,
    pub postings: i64,
}

impl Wallet {
    pub fn reconcile(&self, closed: &Totals) -> Result<()> {
        if self.revision.checked_sub(1) != Some(self.entries)
            || i128::from(self.entries) != i128::from(closed.entries) + i128::from(self.open_holds)
            || i128::from(self.postings)
                != i128::from(closed.postings) + i128::from(self.open_postings)
            || self.available < 0
            || self.refund_reserved < 0
            || self.reserved < self.refund_reserved
            || i128::from(self.available) + i128::from(self.reserved) != closed.balance()
        {
            return Err(INVALID);
        }
        Ok(())
    }
}

// Account IDs are scoped by installation and workspace. The same kind must
// keep its identity across every object, including a later credit.
#[derive(Default)]
pub(super) struct Replay {
    pub totals: Totals,
    pub last: Option<Uuid>,
    accounts: [Option<Uuid>; 6],
    pub held: i128,
    pub refund_held: i128,
}

impl Replay {
    pub fn apply(&mut self, op: &Operation, pending: bool) -> Result<()> {
        if op.id.is_nil() || self.last.is_some_and(|id| op.id <= id) {
            return Err(INVALID);
        }
        self.last = Some(op.id);
        let kinds: Vec<_> = op.entries.iter().map(|e| e.kind.as_str()).collect();
        let refund = match (pending, kinds.as_slice()) {
            (false, ["request_hold", "request_close"])
            | (false, ["request_hold", "request_close", "request_credit"])
            | (
                false,
                [
                    "payment_credit" | "referral_welcome" | "referral_transfer"
                    | "referral_reversal",
                ],
            )
            | (true, ["request_hold"]) => false,
            (false, ["refund_hold", "refund_paid" | "refund_release"])
            | (true, ["refund_hold"]) => true,
            _ => return Err(INVALID),
        };
        if refund != op.refunded_payment.is_some()
            || op.refunded_payment.is_some_and(|p| p.is_nil())
        {
            return Err(INVALID);
        }
        let mut net = [0_i128; 6];
        for (index, entry) in op.entries.iter().enumerate() {
            if entry.id.is_nil() || op.entries[..index].iter().any(|e| e.id == entry.id) {
                return Err(INVALID);
            }
            let mut delta = [0_i128; 6];
            let mut previous = 0;
            for line in &entry.lines {
                if line.sequence <= previous
                    || line.sequence > 3
                    || line.amount == 0
                    || line.account.is_nil()
                {
                    return Err(INVALID);
                }
                previous = line.sequence;
                let slot = match line.kind.as_str() {
                    "customer_available" => 0,
                    "customer_reserved" => 1,
                    "customer_refund_reserved" => 2,
                    "payment_clearing" => 3,
                    "inference_revenue" => 4,
                    "referral_expense" => 5,
                    _ => return Err(INVALID),
                };
                if delta[slot] != 0
                    || self.accounts[slot].is_some_and(|id| id != line.account)
                    || (self.accounts[slot].is_none()
                        && self.accounts.contains(&Some(line.account)))
                {
                    return Err(INVALID);
                }
                self.accounts[slot] = Some(line.account);
                delta[slot] = i128::from(line.amount);
                net[slot] += delta[slot];
            }
            if delta.iter().sum::<i128>() != 0 || !valid_entry(&entry.kind, delta) {
                return Err(INVALID);
            }
            let change = delta[0] + delta[1] + delta[2];
            self.totals.credits += change.max(0);
            self.totals.debits += (-change).max(0);
            self.totals.postings += entry.lines.len() as u64;
            self.totals.entries += 1;
        }
        if !pending && (net[1] != 0 || net[2] != 0 || net[4] < 0) {
            return Err(INVALID);
        }
        self.held += net[1] + net[2];
        self.refund_held += net[2];
        self.totals.operations += 1;
        Ok(())
    }
}

fn valid_entry(kind: &str, delta: [i128; 6]) -> bool {
    match (kind, delta) {
        ("request_hold", [a, b, 0, 0, 0, 0]) => a <= 0 && b >= 0,
        ("request_close", [a, b, 0, 0, c, 0]) => a >= 0 && b <= 0 && c >= 0,
        ("request_credit", [a, 0, 0, 0, b, 0]) => a > 0 && b < 0,
        ("refund_hold", [a, 0, b, 0, 0, 0]) => a < 0 && b > 0,
        ("refund_release", [a, 0, b, 0, 0, 0]) => a > 0 && b < 0,
        ("refund_paid", [0, 0, a, b, 0, 0]) => a < 0 && b > 0,
        ("payment_credit", [a, 0, 0, b, 0, 0]) => a > 0 && b < 0,
        ("referral_welcome" | "referral_transfer", [a, 0, 0, 0, 0, b]) => a > 0 && b < 0,
        ("referral_reversal", [a, 0, 0, 0, 0, b]) => a < 0 && b > 0,
        _ => false,
    }
}
