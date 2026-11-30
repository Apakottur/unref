import celery.signals
from celery.signals import setup_logging, task_prerun, worker_process_init

from proj.celery import app


# Celery calls the receivers that the `connect` decorator of its signals connects.
@setup_logging.connect
def configure_logging(**kwargs) -> None:
    pass


@worker_process_init.connect(weak=False)
def init_worker(**kwargs) -> None:
    pass


@task_prerun.connect(sender=app)
def before_task(**kwargs) -> None:
    pass


@celery.signals.worker_ready.connect
def on_ready(**kwargs) -> None:
    pass


# Not a method that connects a receiver.
@task_prerun.disconnect
def disconnected(**kwargs) -> None:  # expect: 5 [unused-function]
    pass
