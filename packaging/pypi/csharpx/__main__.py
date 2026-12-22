"""Allow invoking `python -m csharpx <args>`."""

import sys
from .cli import main

if __name__ == "__main__":
    sys.exit(main())
