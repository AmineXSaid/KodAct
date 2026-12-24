"""Route table, generated from api.yaml."""

ROUTES = [
    ("GET", "/users/{id}", "get_user"),
    ("POST", "/users", "create_user"),
    ("DELETE", "/sessions/{token}", "end_session"),
]
