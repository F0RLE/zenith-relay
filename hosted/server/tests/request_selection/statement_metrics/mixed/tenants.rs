use super::*;

pub(super) const WAVE: usize = 1500;
pub(super) const REGULAR: usize = 100;

#[derive(Clone, Copy)]
pub(super) enum Audience {
    Single,
    Uneven,
}

pub(super) struct Customer {
    pub workspace: Uuid,
    pub bearer: String,
    pub sent: usize,
    pub streams: usize,
    funding: i64,
    deposits: i64,
}

impl Customer {
    fn new(workspace: Uuid, bearer: String) -> Self {
        Self {
            workspace,
            bearer,
            sent: 0,
            streams: 0,
            funding: CREDIT,
            deposits: 1,
        }
    }
}

impl Audience {
    // Two first visits, then a returning customer. Rotate the recurring
    // cohort each round so each sees JSON as well as streamed responses.
    pub fn index(self, n: usize) -> usize {
        let n = n % WAVE;
        match self {
            Self::Single => 0,
            Self::Uneven if n % 3 == 2 => (n / 3 + n / 300) % REGULAR,
            Self::Uneven => n - n / 3,
        }
    }

    pub async fn fund(self, f: &Fixture, profile: Profile) -> Vec<Customer> {
        let mut first = Customer::new(f.space, f.bearer.clone());
        if profile.body_bytes.is_some() {
            let top_up = 3 * profile.input as i64 * profile.requests as i64;
            payment::invoice(&f.admin, f.space, f.merchant.binding, "large", top_up).await;
            reconcile_paid(&f.pay, &f.merchant, &f.merchant.paid("large-paid", "large"))
                .await
                .unwrap();
            first.deposits += 1;
            first.funding += top_up;
            payment::assert_wallet(&f.admin, f.space, first.funding, first.deposits).await;
        }
        let mut customers = vec![first];
        if matches!(self, Self::Uneven) {
            for n in 1..1000 {
                let (workspace, bearer) =
                    workspace_dispatch_cases::fund_workspace(f, &format!("mixed-tenant-{n}")).await;
                customers.push(Customer::new(workspace, bearer));
            }
        }
        customers
    }

    pub async fn verify(self, f: &Fixture, customers: &[Customer], sale: i64, total: i64) {
        let mut charged = 0;
        let waves = customers.iter().map(|c| c.sent).sum::<usize>() / WAVE;
        for (i, customer) in customers.iter().enumerate() {
            if matches!(self, Self::Uneven) {
                assert_eq!(customer.sent, waves * if i < REGULAR { 6 } else { 1 });
                if i < REGULAR {
                    assert!((1..customer.sent).contains(&customer.streams));
                }
            }
            let debit = customer.sent as i64 * sale - customer.streams as i64 * 260;
            payment::assert_wallet(
                &f.admin,
                customer.workspace,
                customer.funding - debit,
                customer.deposits + 2 * customer.sent as i64,
            )
            .await;
            charged += debit;
        }
        assert_eq!(charged, total);
    }
}
