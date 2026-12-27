"""Request, response and live message formats."""

from datetime import datetime
from typing import Annotated, Any, Literal

from pydantic import BaseModel, ConfigDict, Field, StringConstraints, TypeAdapter

Name = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=100)]
Email = Annotated[
    str,
    StringConstraints(
        strip_whitespace=True, to_lower=True, max_length=320, pattern=r"^[^@\s]+@[^@\s]+$"
    ),
]
Password = Annotated[str, StringConstraints(min_length=10, max_length=200)]
Role = Literal["editor", "viewer"]
JobKind = Literal["export", "smart_edit", "reels", "assistant", "clip_tool"]


class Out(BaseModel):
    model_config = ConfigDict(from_attributes=True)


class RegisterIn(BaseModel):
    email: Email
    name: Name
    password: Password
    invite: str = ""


class LoginIn(BaseModel):
    email: Email
    password: str = Field(max_length=200)


class PasswordIn(BaseModel):
    current: str = Field(max_length=200)
    password: Password


class ResetIn(BaseModel):
    token: str
    password: Password


class UserOut(Out):
    id: str
    email: str
    name: str
    is_admin: bool


class SignedIn(BaseModel):
    token: str
    user: UserOut


class ServerInfo(BaseModel):
    version: str
    needs_first_account: bool
    assistant: bool
    speech_model: bool


class SpeechModel(BaseModel):
    id: str
    megabytes: int
    installed: bool
    used: bool


class SpeechModelIn(BaseModel):
    model: Annotated[str, StringConstraints(pattern=r"^[a-z0-9.-]{1,40}$")] = "small"


WebAddress = Annotated[
    str,
    StringConstraints(strip_whitespace=True, max_length=500, pattern=r"^(https?://\S+)?$"),
]


class AssistantSettings(BaseModel):
    """The language model behind the assistant. Without address or model there is none."""

    base_url: WebAddress = ""
    model: Annotated[str, StringConstraints(strip_whitespace=True, max_length=200)] = ""
    pictures: bool = False
    api_key: str = ""

    @property
    def is_complete(self) -> bool:
        return bool(self.base_url and self.model)


class AssistantIn(BaseModel):
    base_url: WebAddress
    model: Annotated[str, StringConstraints(strip_whitespace=True, max_length=200)]
    pictures: bool = False
    api_key: str | None = Field(None, max_length=500)
    """Missing to keep the key that is stored."""


class LocalModelIn(BaseModel):
    program: Literal["ollama", "lm_studio"]
    # Not something that the command line would take for an option.
    name: Annotated[str, StringConstraints(max_length=200, pattern=r"^[^-\s]\S*$")]


class LocalModel(LocalModelIn):
    recommended: bool
    gigabytes: float | None
    """How much has to be downloaded first."""


class AssistantOut(BaseModel):
    base_url: str
    model: str
    pictures: bool
    has_key: bool


class Skill(BaseModel):
    name: str
    description: str
    instructions: str


class InviteIn(BaseModel):
    project_id: str | None = None
    role: Role = "editor"


class TokenOut(BaseModel):
    token: str
    expires_at: datetime


class ProjectIn(BaseModel):
    name: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=200)]
    kind: Literal["vertical", "horizontal"]
    document: dict[str, Any] | None = None
    """An existing project to import. Its media has to be uploaded afterwards."""


class ProjectOut(BaseModel):
    id: str
    name: str
    kind: str
    role: str
    updated_at: datetime


class DeletedProject(ProjectOut):
    gone_at: datetime
    """Until then it can be restored."""


class VersionIn(BaseModel):
    name: Name | None = None


class VersionOut(BaseModel):
    id: str
    name: str | None
    at: int
    """When the project looked like this, in milliseconds since 1970."""


class MediaStatus(Out):
    asset_id: str
    status: str


class ProjectAccess(ProjectOut):
    media_query: str
    """Appended to media links, because players cannot send an Authorization header."""
    media: list[MediaStatus]


class MemberIn(BaseModel):
    email: Email
    role: Role = "editor"


class MemberOut(BaseModel):
    user_id: str
    name: str
    email: str
    role: str


class UploadIn(BaseModel):
    file_name: Annotated[str, StringConstraints(min_length=1, max_length=255)]
    size: int = Field(gt=0)
    asset_id: str | None = Field(None, max_length=64)
    """Fills in the missing file of an imported project."""


class UploadOut(BaseModel):
    id: str
    received: int
    size: int
    asset: dict[str, Any] | None = None
    """Set once the whole file has arrived and is part of the project."""


class JobIn(BaseModel):
    kind: JobKind
    options: dict[str, Any] = {}


class JobOut(Out):
    id: str
    kind: str
    status: str
    progress: int
    step: str | None
    result: dict[str, Any] | None
    error: str | None
    created_at: datetime


class Presence(BaseModel):
    sequence_id: str = Field("", max_length=64)
    playhead_ms: int = 0
    clip_id: str = Field("", max_length=64)
    pointer: tuple[float, float] | None = None


class AuthMessage(BaseModel):
    type: Literal["auth"]
    token: str


class ApplyMessage(BaseModel):
    type: Literal["apply"]
    request_id: str = Field(min_length=1, max_length=64)
    command: dict[str, Any]
    """Checked by the editing engine, which owns the rules."""


class PresenceMessage(BaseModel):
    type: Literal["presence"]
    presence: Presence


class ResyncMessage(BaseModel):
    type: Literal["resync"]


ClientMessage = Annotated[
    AuthMessage | ApplyMessage | PresenceMessage | ResyncMessage, Field(discriminator="type")
]
client_message: TypeAdapter[ClientMessage] = TypeAdapter(ClientMessage)
