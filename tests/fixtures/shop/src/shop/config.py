DEFAULT_CURRENCY = "EUR"


def currency(settings: dict[str, str]) -> str:
    return settings.get("currency") or DEFAULT_CURRENCY
