//! The verdict on the place of one file against the places architecture.hy declares.

use std::collections::BTreeSet;
use std::path::Path;

use super::architecture;
use super::explain;
use super::layers;

/// Comparison of a file against the location declarations (as declared, a file in an undeclared location, a dir not in the declaration).
pub(super) enum PlaceVerdict {
    Declared,
    UndeclaredPlace(explain::PlaceProblem),
    UndeclaredDirectory { dir: String, problem: explain::DirectoryProblem },
}

/// Checks one file against the declaration.
pub(super) fn place_verdict(rel: &str, architecture: &architecture::Architecture) -> PlaceVerdict {
    let root = layers::normalize_dir(&architecture.root);
    let rest = rel.strip_prefix(&format!("{}/", root)).unwrap_or(rel);
    // Package markers (`__init__.py`, `__init__.hy`) are not modules of a location.
    if Path::new(rel).file_stem().is_some_and(|stem| stem == "__init__") {
        return PlaceVerdict::Declared;
    }
    let parts: Vec<&str> = rest.split('/').collect();
    // Under the simulated environment's location (:verification-environment) counts as declared — a location that is not a service.
    if let (Some(place), [first, _, ..]) = (architecture.verification_environment.as_deref(), parts.as_slice()) {
        if *first == place {
            return PlaceVerdict::Declared;
        }
    }
    let service_layers: BTreeSet<&str> =
        architecture.layers.iter().map(|l| l.name.as_str()).filter(|l| architecture.foundation.as_deref() != Some(*l)).collect();
    match parts.as_slice() {
        [file] if Path::new(file).file_stem().and_then(|stem| stem.to_str()).is_some_and(|stem| architecture.root_modules.iter().any(|m| m == stem)) => {
            PlaceVerdict::Declared
        }
        [_file] => PlaceVerdict::UndeclaredPlace(explain::PlaceProblem::DirectlyUnderRoot),
        [first, ..] if architecture.foundation.as_deref() == Some(*first) => PlaceVerdict::Declared,
        [first, _file] if architecture.shared.as_deref() == Some(*first) || architecture.service_by_dir(first).is_some() => {
            PlaceVerdict::UndeclaredPlace(explain::PlaceProblem::DirectlyUnderService { service: first.to_string() })
        }
        [first, second, ..] if architecture.shared.as_deref() == Some(*first) => {
            if service_layers.contains(second) {
                PlaceVerdict::Declared
            } else {
                PlaceVerdict::UndeclaredDirectory {
                    dir: format!("{}/{}/{}", root, first, second),
                    problem: explain::DirectoryProblem::LayerNotDeclared { service: first.to_string(), layer: second.to_string(), declared: service_layers.iter().map(|l| l.to_string()).collect() },
                }
            }
        }
        [first, second, ..] => match architecture.service_by_dir(first) {
            Some(service) if service.layers.iter().any(|l| l == second) => PlaceVerdict::Declared,
            Some(service) => PlaceVerdict::UndeclaredDirectory {
                dir: format!("{}/{}/{}", root, first, second),
                problem: explain::DirectoryProblem::LayerNotDeclared { service: service.name.clone(), layer: second.to_string(), declared: service.layers.clone() },
            },
            None => PlaceVerdict::UndeclaredDirectory {
                dir: format!("{}/{}", root, first),
                problem: explain::DirectoryProblem::ServiceNotDeclared { dir: first.to_string(), services: architecture.services.iter().map(|s| s.name.clone()).collect() },
            },
        },
        [] => PlaceVerdict::Declared,
    }
}
