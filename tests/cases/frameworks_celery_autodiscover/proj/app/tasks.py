from celery import shared_task


# `autodiscover_tasks` imports the `tasks` module of each package.
@shared_task
def send_email() -> None:
    pass
