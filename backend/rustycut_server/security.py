"""Passwords, session tokens and signed media links."""

import asyncio
import hashlib
import hmac
import secrets
import time
from collections import OrderedDict, deque

from argon2 import PasswordHasher
from argon2.exceptions import Argon2Error, InvalidHashError

_hasher = PasswordHasher()
_DUMMY_HASH = _hasher.hash(secrets.token_urlsafe(16))
MEDIA_LINK_SECONDS = 12 * 60 * 60


async def hash_password(password: str) -> str:
    return await asyncio.to_thread(_hasher.hash, password)


async def verify_password(stored: str | None, password: str) -> bool:
    """Takes equally long for unknown accounts, so attackers cannot tell them apart."""

    def check() -> bool:
        try:
            return _hasher.verify(stored or _DUMMY_HASH, password) and stored is not None
        except (Argon2Error, InvalidHashError):
            return False

    return await asyncio.to_thread(check)


def new_token() -> str:
    return secrets.token_urlsafe(32)


def hash_token(token: str) -> str:
    return hashlib.sha256(token.encode()).hexdigest()


def _signature(secret: str, project_id: str, expires: int) -> str:
    message = f"media:{project_id}:{expires}".encode()
    return hmac.new(secret.encode(), message, hashlib.sha256).hexdigest()


def media_query(secret: str, project_id: str) -> str:
    expires = int(time.time()) + MEDIA_LINK_SECONDS
    return f"expires={expires}&signature={_signature(secret, project_id, expires)}"


def media_query_valid(secret: str, project_id: str, expires: int, signature: str) -> bool:
    expected = _signature(secret, project_id, expires)
    return expires > time.time() and hmac.compare_digest(expected, signature)


class RateLimiter:
    """Allows a number of attempts per key within a sliding window."""

    def __init__(self, attempts: int, seconds: float, max_keys: int = 10_000) -> None:
        self._attempts = attempts
        self._seconds = seconds
        self._max_keys = max_keys
        self._seen: OrderedDict[str, deque[float]] = OrderedDict()

    def allow(self, key: str) -> bool:
        now = time.monotonic()
        times = self._seen.setdefault(key, deque())
        self._seen.move_to_end(key)
        if len(self._seen) > self._max_keys:
            self._seen.popitem(last=False)
        while times and times[0] < now - self._seconds:
            times.popleft()
        if len(times) >= self._attempts:
            return False
        times.append(now)
        return True
