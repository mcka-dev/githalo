use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SyncOrder {
    #[default]
    PushThenPull,
    PullThenPush,
}

impl SyncOrder {
    pub fn label(self) -> &'static str {
        match self {
            Self::PushThenPull => tr!(SYNC_PUSH_THEN_PULL),
            Self::PullThenPush => tr!(SYNC_PULL_THEN_PUSH),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::PushThenPull => tr!(SYNC_PUSH_FIRST_DESCRIPTION),
            Self::PullThenPush => tr!(SYNC_PULL_FIRST_DESCRIPTION),
        }
    }
}

pub fn preview_sync(target: &WorktreeTarget, order: SyncOrder) -> Result<RemotePreview, String> {
    let mut pull = preview_pull(target)?;
    if pull.endpoint.is_none() || pull.tracking_ref.is_none() {
        return Err(tr!(SYNC_NEEDS_UPSTREAM).into());
    }
    ensure_ready(&pull.state)?;
    // Both operations must use the tracked branch, even with a separate push.default.
    let push = preview_push_for_branch(target, None, Some((pull.remote(), pull.remote_ref())))?;
    if pull.state != push.state || pull.tracking_ref != push.tracking_ref {
        return Err(STALE.get().into());
    }
    if push.expected_tracking_oid.is_none() {
        return Err(tr!(SYNC_NEEDS_UPSTREAM).into());
    }
    pull.kind = RemoteOperation::Sync(order);
    pull.sync_push = Some(Box::new(push));
    Ok(pull)
}

fn ensure_ready(state: &WorktreeState) -> Result<(), String> {
    if crate::repo_admin::detect_in_progress_op(&state.target.root).is_some()
        || !checked(
            state.command().args(["ls-files", "--unmerged", "-z", "--"]),
            tr!(SYNC_CHECK_CONFLICTS),
        )?
        .is_empty()
    {
        return Err(tr!(SYNC_IN_PROGRESS).into());
    }
    Ok(())
}

pub(super) fn run_sync(
    mut pull: RemotePreview,
    order: SyncOrder,
    strategy: PullStrategy,
    report: &mut dyn FnMut(RemoteProgress),
) -> Result<RemoteOutcome, Box<RemoteFailure>> {
    pull.kind = RemoteOperation::Pull;
    let push = pull.sync_push.take().expect("verified sync preview");
    let push_first = order == SyncOrder::PushThenPull;
    let mut progress = |pushing: bool, mut event: RemoteProgress| {
        let step = if pushing == push_first { 1 } else { 2 };
        let label = if pushing {
            tr!(COMMON_PUSH)
        } else {
            tr!(COMMON_PULL)
        };
        event.detail = format!("{step}/2 · {label} · {}", event.detail);
        report(event);
    };
    let options = PushOptions::default();
    match order {
        SyncOrder::PushThenPull => {
            let sent = run_push(&push, &options, &mut |p| progress(true, p));
            // A pre-push hook or another client may have changed the checkout.
            let result = verify_preview(&pull)
                .and_then(|_| ensure_ready(&pull.state))
                .map_err(Box::<RemoteFailure>::from)
                .and_then(|_| run_pull(&pull, strategy, &mut |p| progress(false, p)))
                .map_err(|mut failure| {
                    failure.message = match &sent {
                        Ok(_) => tr_format!(SyncPushDonePullFailed, reason = &failure.message),
                        Err(push) => tr_format!(SyncBothFailed, push, pull = &failure.message),
                    };
                    failure
                })?;
            if let Err(reason) = sent
                && let RemoteOutcome::Pulled { head_oid, fetched } = result
            {
                // A rejected push followed by a fast-forward can already be in sync.
                let same_url = pull.endpoint.as_ref().map(|e| &e.url)
                    == push.endpoint.as_ref().map(|e| &e.url);
                if same_url
                    && matches!(&fetched, Some(FetchOutcome::Fetched { oid, .. }) if oid == &head_oid)
                {
                    return Ok(RemoteOutcome::Pulled { head_oid, fetched });
                }
                return Err(Box::new(RemoteFailure {
                    message: tr_format!(SyncPushFailedPullDone, reason),
                    fetched,
                }));
            }
            Ok(result)
        }
        SyncOrder::PullThenPush => {
            let result =
                run_pull(&pull, strategy, &mut |p| progress(false, p)).map_err(|mut failure| {
                    failure.message = tr_format!(SyncPullFailed, reason = &failure.message);
                    failure
                })?;
            let RemoteOutcome::Pulled {
                head_oid,
                mut fetched,
            } = result
            else {
                // Keep the conflict banner and never push a conflicted pull.
                return Ok(result);
            };
            let sent = push_after_pull(&pull, &push, &head_oid)
                .and_then(|updated| run_push(&updated, &options, &mut |p| progress(true, p)));
            if let Err(reason) = sent {
                return Err(Box::new(RemoteFailure {
                    message: tr_format!(SyncPullDonePushFailed, reason),
                    fetched,
                }));
            }
            // The push has advanced the tracking ref since the fetch.
            if let Some(FetchOutcome::Fetched { oid, .. }) = &mut fetched {
                oid.clone_from(&head_oid);
            }
            Ok(RemoteOutcome::Pulled { head_oid, fetched })
        }
    }
}

fn push_after_pull(
    pull: &RemotePreview,
    push: &RemotePreview,
    head_oid: &str,
) -> Result<Box<RemotePreview>, String> {
    let current = preview_sync(pull.worktree(), SyncOrder::PullThenPush)?;
    let updated = current.sync_push.ok_or_else(|| STALE.get().to_owned())?;
    if current.state.identity != pull.state.identity
        || current.branch_ref != pull.branch_ref
        || current.branch_oid != head_oid
        || current.remote != pull.remote
        || current.remote_ref != pull.remote_ref
        || current.tracking_ref != pull.tracking_ref
        || current.endpoint != pull.endpoint
        || updated.endpoint != push.endpoint
        || updated.push_submodules != push.push_submodules
    {
        return Err(STALE.get().into());
    }
    Ok(updated)
}
