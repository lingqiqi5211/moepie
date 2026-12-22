//! The gateway agents send their requests to: the model routes,
//! `/v1/magpie/*`, `/me`, the guards in front of them and the in-process
//! JavaScript middleware. It knows nothing of local agents or the desktop.
