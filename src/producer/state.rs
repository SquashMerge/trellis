//! Private producer state moved to storage (S8, #1071): `crate::store::producer_state`. Its
//! names are re-exported here at their old paths.
pub use crate::store::producer_state::{
    BUILD_DATA_MAX_BYTES, BuildDataFault, BuildDataKept, BuildDataStage, BuildDataStep,
    DaemonIdentity, LastImported, MAX_APPROVAL_BYTES, PickupConfig, PickupEntry, RETAINED_RUNS,
    ResidentRecord, RunOrigin, RunRecord, RunState, StagedBuildData, StateDir, StateLocation,
    SweepReport, no_build_data_fault, now_millis,
};
