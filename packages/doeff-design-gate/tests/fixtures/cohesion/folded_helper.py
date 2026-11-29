"""Records an order."""


def _priced(order: dict, log):
    log.append(order["note"])
    return order["price"]


def record(order: dict, log):
    """Records the price of the order."""
    return _priced(order, log)
