"""Prints a link that sets a new password, for an administrator who cannot sign in any more.

docker compose exec app rustycut-reset-password anna@example.com
"""

import argparse
import asyncio
import sys

from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, create_async_engine

from .config import Settings
from .models import User
from .security import RESET_HOURS, new_reset


async def create_link(settings: Settings, email: str) -> str | None:
    """The end of the address, because the server does not know under which name people reach it."""
    settings.locate()
    engine = create_async_engine(settings.database_url)
    try:
        async with AsyncSession(engine) as db:
            user = await db.scalar(select(User).where(User.email == email.strip().lower()))
            if user is None:
                return None
            token, _ = await new_reset(db, user.id)
            await db.commit()
            return f"/#/reset/{token}"
    finally:
        await engine.dispose()


def main() -> None:
    parser = argparse.ArgumentParser(description="Creates a link that sets a new password.")
    parser.add_argument("email", help="the address that the account signs in with")
    link = asyncio.run(create_link(Settings(), parser.parse_args().email))
    if link is None:
        sys.exit("There is no account with this email.")
    print(f"Open the address of your server with this at the end, within {RESET_HOURS} hours:")
    print(link)


if __name__ == "__main__":
    main()
