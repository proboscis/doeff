"""Deploys a target from the command line."""
import argparse


def plan(target):
    """Spells the plan of a deployment."""
    return f"would deploy {target}"


def push(target, region):
    """Pushes the target to the region."""
    return f"{target}@{region}"


def notify(webhook, result):
    """Posts the result to the webhook."""
    print(webhook, result)


def deploy(target, region, dry_run=False):
    """Deploys the target to the region."""
    if dry_run:
        return plan(target)
    return push(target, region)


def main(argv):
    """Runs the command line."""
    args = argparse.ArgumentParser().parse_args(argv)
    if args.dry_run:
        print(plan(args.target))
        return 0
    result = deploy(args.target, args.region)
    if args.notify:
        notify(args.webhook, result)
    return result
