"""Deploys a target from the command line."""
import argparse
from dataclasses import dataclass


@dataclass(frozen=True)
class DryRun:
    """The run that only spells the plan."""

    target: str


@dataclass(frozen=True)
class Deploy:
    """The run that pushes the target."""

    target: str
    region: str


def parse_cli(ns: argparse.Namespace) -> DryRun | Deploy:
    """Turns the parsed arguments into the run mode."""
    if ns.dry_run:
        return DryRun(target=ns.target)
    return Deploy(target=ns.target, region=ns.region)


def plan(mode: DryRun) -> str:
    """Spells the plan of a dry run."""
    return f"would deploy {mode.target}"


def push(mode: Deploy) -> str:
    """Pushes the target of a deployment to its region."""
    return f"{mode.target}@{mode.region}"


def run(mode: DryRun | Deploy) -> str:
    """Runs the variant handler of the mode."""
    match mode:
        case DryRun():
            return plan(mode)
        case Deploy():
            return push(mode)


def main(argv: list[str]) -> str:
    """Runs the command line."""
    return run(parse_cli(argparse.ArgumentParser().parse_args(argv)))
