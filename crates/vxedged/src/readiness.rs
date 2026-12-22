//! Point-in-time checks only. Never reserve a slot, enqueue a job or change policy.
use crate::{
    campaign,
    errors::{self, R},
    execution::{self, Profile},
    jobs::now_ms,
};
use tonic::{Request, Status};
use vxedge_api::v1::{
    ExperimentReadinessRequest, ExperimentReadinessResponse as Snapshot, HostCheck, PlanProblem,
    WorkspacePlanRequest, manifest_ref::Source, workspace_service_server::WorkspaceService,
};

fn verify(root: &std::path::Path, expected: &str) -> Result<(), Status> {
    let digest = vxedge_core::pkg::package_digest(root)
        .map_err(|e| errors::invalid(R::WorkspaceInvalid, e.to_string()))?;
    if digest != expected {
        return Err(errors::precondition(
            R::LockMismatch,
            "package digest changed",
        ));
    }
    Ok(())
}

fn check_result(snapshot: &mut Snapshot, name: &str, result: Result<(), String>) {
    if let Err(detail) = &result {
        snapshot.problems.push(PlanProblem {
            subject: name.into(),
            detail: detail.clone(),
            reason: R::HostRequirementUnmet as i32,
        });
    }
    snapshot.host_checks.push(HostCheck {
        name: name.into(),
        passed: result.is_ok(),
        detail: result.err().unwrap_or_default(),
    });
}

pub async fn check(
    svc: &campaign::CampaignSvc,
    req: ExperimentReadinessRequest,
) -> Result<Snapshot, Status> {
    let root = match req.manifest.as_ref().and_then(|m| m.source.as_ref()) {
        Some(Source::Path(p)) if std::path::Path::new(p).is_dir() => std::path::PathBuf::from(p),
        Some(Source::Package(d)) if d == &req.package_digest => crate::package::cached_dir(d)?,
        _ => {
            return Err(errors::invalid(
                R::InvalidRequest,
                "expected a package directory or matching cached package",
            ));
        }
    };
    let policy = Profile::configured().map_err(|e| errors::precondition(R::ParameterInvalid, e))?;
    let (path, digest, profile) = (
        root.clone(),
        req.package_digest.clone(),
        req.profile.clone(),
    );
    let (plan, inventory) = tokio::task::spawn_blocking(move || {
        verify(&path, &digest)?;
        let plan = campaign::plan_of(&path, (!profile.is_empty()).then_some(profile.as_str()))?;
        let ws = vxedge_core::Workspace::load(&path)
            .map_err(|e| errors::invalid(R::WorkspaceInvalid, e.to_string()))?;
        let text = vxedge_core::Workspace::read_text(&path)
            .map_err(|e| errors::invalid(R::WorkspaceInvalid, e.to_string()))?;
        let model = vxedge_core::model::load_yaml(&text)
            .map_err(|e| errors::invalid(R::WorkspaceInvalid, e.to_string()))?;
        Ok::<_, Status>((plan, campaign::needs_inventory(&model, &ws)))
    })
    .await
    .map_err(|_| Status::internal("campaign planning failed"))??;

    let workspace = svc
        .planner
        .plan(Request::new(WorkspacePlanRequest {
            manifest: req.manifest,
            unlocked: false,
        }))
        .await?
        .into_inner();
    let mut snapshot = Snapshot {
        profile: req.profile,
        execution_profile: match policy {
            Profile::Development => "development",
            Profile::Controlled => "controlled",
            Profile::Scientific => "scientific",
        }
        .into(),
        trial_count: plan.trials.len() as u32,
        host_checks: workspace.host_checks,
        problems: plan.problems,
        ..Default::default()
    };
    snapshot.problems.extend(workspace.problems);
    if policy.guarded() {
        let placement = execution::observe(policy).map(|(_, sample)| {
            snapshot.cpus = sample.cpus;
            snapshot.partition = sample.partition;
            snapshot.cpu_pressure = sample.cpu_pressure;
        });
        check_result(&mut snapshot, "CPU partition", placement);
        if inventory {
            let result = execution::inventory(&svc.steps.containers)
                .await
                .map(|ms| snapshot.inventory_ms = Some(ms));
            check_result(&mut snapshot, "Podman inventory", result);
        }
    }
    // An editor may have changed the package while the host probes ran.
    snapshot.package_digest = tokio::task::spawn_blocking(move || {
        verify(&root, &req.package_digest)?;
        Ok::<_, Status>(req.package_digest)
    })
    .await
    .map_err(|_| Status::internal("package verification failed"))??;
    snapshot.ready = workspace.valid
        && snapshot.trial_count > 0
        && snapshot.problems.is_empty()
        && !snapshot.host_checks.is_empty()
        && snapshot.host_checks.iter().all(|c| c.passed);
    snapshot.observed_unix_ms = now_ms();
    Ok(snapshot)
}
