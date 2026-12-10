# A script runs on its own, so it counts as a root.
from app.helpers import run_pipeline


def main():
    run_pipeline()


if __name__ == "__main__":
    main()
