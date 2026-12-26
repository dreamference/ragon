"""The error raised when a model server needs Docker and Docker is not there."""


class DockerUnavailableError(RuntimeError):
    """Docker is not installed or its daemon does not answer; another engine in a container fails the same way."""
