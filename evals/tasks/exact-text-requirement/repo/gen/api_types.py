"""Types for the public API, generated from api.yaml."""

from dataclasses import dataclass


@dataclass
class User:
    id: int
    email: str


@dataclass
class Session:
    token: str
    user: User
