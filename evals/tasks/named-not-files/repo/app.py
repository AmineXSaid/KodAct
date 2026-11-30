ROUTES = {"/": "home"}


def handle(path):
    return ROUTES.get(path, "not found")
