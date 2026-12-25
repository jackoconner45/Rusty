//! Port of `packages/ai/src/utils/abort-signals.ts`.

use tokio_util::sync::CancellationToken;

/// A combined cancellation token plus the guard that keeps propagation alive.
pub struct CombinedAbortSignal {
	pub token: Option<CancellationToken>,
	guards: Vec<tokio::task::JoinHandle<()>>,
}

impl CombinedAbortSignal {
	pub fn cleanup(self) {
		for guard in self.guards {
			guard.abort();
		}
	}
}

pub fn combine_abort_signals(signals: &[Option<CancellationToken>]) -> CombinedAbortSignal {
	let active: Vec<CancellationToken> = signals.iter().flatten().cloned().collect();
	if active.is_empty() {
		return CombinedAbortSignal {
			token: None,
			guards: Vec::new(),
		};
	}
	if active.len() == 1 {
		return CombinedAbortSignal {
			token: Some(active[0].clone()),
			guards: Vec::new(),
		};
	}
	let combined = CancellationToken::new();
	let mut guards = Vec::new();
	for signal in active {
		let combined = combined.clone();
		guards.push(tokio::spawn(async move {
			signal.cancelled().await;
			combined.cancel();
		}));
	}
	CombinedAbortSignal {
		token: Some(combined),
		guards,
	}
}
