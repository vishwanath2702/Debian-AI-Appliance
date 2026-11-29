#!/usr/bin/env python3
"""DAIA graphical Model Manager."""

import importlib.util
import json
import os
import re
import sys
import tempfile
import webbrowser
from pathlib import Path

from PyQt6.QtCore import QProcess, Qt
from PyQt6.QtWidgets import (
    QApplication,
    QFileDialog,
    QLabel,
    QListWidget,
    QListWidgetItem,
    QLineEdit,
    QMainWindow,
    QMessageBox,
    QPushButton,
    QProgressBar,
    QTabWidget,
    QTableWidget,
    QTableWidgetItem,
    QTextEdit,
    QVBoxLayout,
    QWidget,
)



def suggested_import_name(filename, metadata_name=None):
    """Prefer declared metadata; fall back to the GGUF filename."""

    candidates = []

    if isinstance(metadata_name, str):
        candidates.append(metadata_name)

    if isinstance(filename, str) and filename.lower().endswith(".gguf"):
        candidates.append(filename[:-5])

    for candidate in candidates:
        # Registration accepts a restricted single-component name.
        # Preserve case and punctuation; normalize ASCII spaces only.
        name = re.sub(r" +", "-", candidate.strip(" "))

        if re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", name):
            return name

    return ""


class InstalledTab(QWidget):
    """Read-only view of locally registered Ollama models."""

    def __init__(self, parent=None):
        super().__init__(parent)

        self.process = QProcess(self)
        self.process.finished.connect(self._finished)
        self.process.errorOccurred.connect(self._process_error)

        self.status = QLabel("Select Refresh to load installed Ollama models.")
        self.table = QTableWidget(0, 6)
        self.table.setHorizontalHeaderLabels(
            ["Model", "Size", "Parameters", "Quantization", "Family", "Modified"]
        )
        self.table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        self.table.setSelectionBehavior(QTableWidget.SelectionBehavior.SelectRows)
        self.table.setSelectionMode(QTableWidget.SelectionMode.SingleSelection)
        self.table.itemSelectionChanged.connect(self._selection_changed)
        self.output = QTextEdit()
        self.output.setReadOnly(True)
        self.output.hide()

        self.refresh_button = QPushButton("Refresh")
        self.refresh_button.clicked.connect(self.refresh)
        self.benchmark_button = QPushButton("Benchmark Selected Model")
        self.benchmark_button.setEnabled(False)
        self.benchmark_button.clicked.connect(self.benchmark_selected)
        self.benchmark_tab = None

        layout = QVBoxLayout(self)
        layout.addWidget(self.status)
        layout.addWidget(self.table)
        layout.addWidget(self.output)
        layout.addWidget(self.refresh_button)
        layout.addWidget(self.benchmark_button)

        self.recommendation_process = QProcess(self)
        self.recommendation_process.finished.connect(self._recommendations_finished)
        self.recommendation_process.errorOccurred.connect(self._recommendations_error)
        self.recommendation_status = QLabel("Online recommendations have not been loaded.")
        self.recommendation_table = QTableWidget(0, 4)
        self.recommendation_table.setHorizontalHeaderLabels(
            ["Recommended model", "Est. tok/s", "Quality", "Hardware fit"]
        )
        self.recommendation_table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        self.recommend_button = QPushButton("Recommend Models (Online)")
        self.recommend_button.clicked.connect(self.recommend_models)
        layout.addWidget(self.recommendation_status)
        layout.addWidget(self.recommendation_table)
        layout.addWidget(self.recommend_button)

    def recommend_models(self):
        if self.recommendation_process.state() != QProcess.ProcessState.NotRunning:
            return
        self.recommendation_table.setRowCount(0)
        self.recommend_button.setEnabled(False)
        self.recommendation_status.setText("Checking online recommendations...")
        command = os.environ.get(
            "DAIA_WHICHLLM_COMMAND", "/usr/libexec/daia/daia-whichllm-online.py"
        )
        self.recommendation_process.start(command, [])

    def _recommendations_finished(self, exit_code, exit_status):
        stdout = bytes(self.recommendation_process.readAllStandardOutput())
        stderr = bytes(self.recommendation_process.readAllStandardError())
        self.recommend_button.setEnabled(True)
        try:
            if exit_status != QProcess.ExitStatus.NormalExit or exit_code != 0:
                raise ValueError(stderr.decode("utf-8", "replace")[:300])
            if len(stdout) > 1024 * 1024:
                raise ValueError("Recommendation output too large")
            result = json.loads(stdout)
            if not isinstance(result, dict) or result.get("schema_version") != 1:
                raise ValueError("Invalid recommendation schema")
            models = result.get("models")
            if not isinstance(models, list) or len(models) > 10:
                raise ValueError("Invalid recommendations")
            rows = []
            for model in models:
                if not isinstance(model, dict):
                    raise ValueError("Invalid recommendation row")
                name = model.get("model_id")
                if not isinstance(name, str) or len(name) > 256:
                    raise ValueError("Invalid model identifier")
                rows.append([name, str(model.get("estimated_tok_per_sec") or "—"),
                             str(model.get("quality_score") or "—"),
                             str(model.get("fit_type") or "Unknown")])
            for row in rows:
                index = self.recommendation_table.rowCount()
                self.recommendation_table.insertRow(index)
                for column, value in enumerate(row):
                    self.recommendation_table.setItem(
                        index, column, QTableWidgetItem(value[:256])
                    )
            self.recommendation_status.setText(
                "WhichLLM estimates only — not DAIA measured benchmarks."
            )
        except (ValueError, TypeError) as error:
            self.recommendation_table.setRowCount(0)
            self.recommendation_status.setText(
                "Online recommendations unavailable: " + str(error)[:160]
            )

    def _recommendations_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.recommend_button.setEnabled(True)
            self.recommendation_status.setText("Online recommendation helper unavailable.")

    def stop_recommendations(self):
        if self.recommendation_process.state() != QProcess.ProcessState.NotRunning:
            self.recommendation_process.kill()
            self.recommendation_process.waitForFinished(3000)

    def attach_benchmark(self, benchmark):
        self.benchmark_tab = benchmark
        # Benchmark runner is retained without an embedded UI.
        benchmark.hide()
        benchmark.status_target = self.status
        self._selection_changed()

    def _selection_changed(self):
        self.benchmark_button.setEnabled(
            self.benchmark_tab is not None
            and self.process.state() == QProcess.ProcessState.NotRunning
            and bool(self.selected_model_name())
        )

    def selected_model_name(self):
        row = self.table.currentRow()
        if row < 0 or not self.table.selectionModel().isRowSelected(row):
            return None
        item = self.table.item(row, 0)
        return item.text() if item and item.text().strip() else None

    def benchmark_selected(self):
        name = self.selected_model_name()
        if name and self.benchmark_tab is not None:
            self.benchmark_tab.model_name.setText(name)
            self.benchmark_tab.run_benchmark()

    def refresh(self):
        if self.process.state() != QProcess.ProcessState.NotRunning:
            return

        self.output.clear()
        self.output.hide()
        self.table.setRowCount(0)
        self._selection_changed()
        self.status.setText("Loading installed Ollama models...")
        self.refresh_button.setEnabled(False)

        command = os.environ.get("DAIA_COMMAND", "/usr/bin/daia")
        self.process.start(command, ["model", "installed", "--json"])

    def _finished(self, exit_code, exit_status):
        stdout = bytes(self.process.readAllStandardOutput()).decode(
            "utf-8", errors="replace"
        )
        stderr = bytes(self.process.readAllStandardError()).decode(
            "utf-8", errors="replace"
        )

        self.refresh_button.setEnabled(True)

        if (
            exit_status == QProcess.ExitStatus.NormalExit
            and exit_code == 0
        ):
            try:
                models = json.loads(stdout)
                if not isinstance(models, list):
                    raise ValueError("Inventory must be a JSON array")
                for model in models:
                    if not isinstance(model, dict):
                        raise ValueError("Invalid model entry")
                    details = model.get("details") or {}
                    if not isinstance(details, dict):
                        raise ValueError("Invalid model details")
                    if not isinstance(model.get("name"), str):
                        raise ValueError("Missing model name")
                    size = model.get("size_bytes")
                    if type(size) is not int or size < 0:
                        raise ValueError("Invalid model size")
                    row = self.table.rowCount()
                    self.table.insertRow(row)
                    values = [
                        model["name"],
                        f"{size / (1024 ** 3):.2f} GiB",
                        details.get("parameter_size") or "",
                        details.get("quantization_level") or "",
                        details.get("family") or "",
                        model.get("modified_at") or "",
                    ]
                    for column, value in enumerate(values):
                        self.table.setItem(
                            row, column, QTableWidgetItem(str(value))
                        )
                self.status.setText(
                    f"Installed Ollama models: {len(models)}"
                )
            except (ValueError, TypeError) as error:
                self.table.setRowCount(0)
                self.status.setText("Invalid installed-model inventory.")
                self.output.setPlainText(str(error))
                self.output.show()
        else:
            self.status.setText("Unable to load installed models.")
            self.output.setPlainText(stderr or stdout or "Unknown CLI error.")
            self.output.show()

    def _process_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.status.setText("Unable to start DAIA CLI.")
            self.output.setPlainText(self.process.errorString())
            self.output.show()
            self.refresh_button.setEnabled(True)


class ImportTab(QWidget):
    """Read-only discovery of model source volumes."""

    def __init__(self, parent=None):
        super().__init__(parent)

        self.process = QProcess(self)
        self.process.finished.connect(self._finished)
        self.process.errorOccurred.connect(self._process_error)

        self.model_process = QProcess(self)
        self.model_process.finished.connect(self._models_finished)
        self.model_process.errorOccurred.connect(self._models_error)

        self.import_process = QProcess(self)
        self.import_process.finished.connect(self._import_finished)
        self.import_process.errorOccurred.connect(self._import_error)
        self.import_process.readyReadStandardOutput.connect(
            self._read_import_progress
        )

        self.import_output_buffer = ""
        self.import_total_bytes = None
        self.import_copied_bytes = 0
        self.failed_import_name = None
        self.active_import_name = None
        self.active_import_filename = None

        self.recovery_process = QProcess(self)
        self.recovery_process.finished.connect(self._recovery_finished)
        self.recovery_process.errorOccurred.connect(self._recovery_error)

        self.recovery_status_process = QProcess(self)
        self.recovery_status_process.finished.connect(
            self._recovery_status_finished
        )
        self.recovery_status_process.errorOccurred.connect(
            self._recovery_status_error
        )
        self.pending_recovery_name = None

        self.status = QLabel("Select Scan to discover model source volumes.")

        self.volumes = QListWidget()
        self.volumes.setSelectionMode(
            QListWidget.SelectionMode.SingleSelection
        )

        self.output = QTextEdit()
        self.output.setReadOnly(True)
        self.output.hide()

        self.scan_button = QPushButton("Scan source volumes")
        self.scan_button.clicked.connect(self.scan)

        self.models = QListWidget()
        self.models.setSelectionMode(
            QListWidget.SelectionMode.SingleSelection
        )

        self.models_button = QPushButton("Find GGUF models")
        self.models_button.setEnabled(False)
        self.models_button.clicked.connect(self.find_models)

        self.model_name = QLineEdit()
        self.model_name.setPlaceholderText("Detected model name (editable)")
        self.model_name.setEnabled(False)
        self.model_name.textChanged.connect(self._model_name_changed)

        self.import_button = QPushButton("Review GGUF import")
        self.import_button.setEnabled(False)
        self.import_button.clicked.connect(self.review_import)

        self.recovery_button = QPushButton("Retry Ollama registration")
        self.recovery_button.setEnabled(False)
        self.recovery_button.hide()
        self.recovery_button.clicked.connect(self.review_recovery)

        self.progress = QProgressBar()
        self.progress.setRange(0, 100)
        self.progress.setValue(0)
        self.progress.hide()

        self.models.currentItemChanged.connect(
            self._model_selection_changed
        )
        self.volumes.currentItemChanged.connect(
            self._volume_selection_changed
        )

        layout = QVBoxLayout(self)
        layout.addWidget(self.status)
        layout.addWidget(self.volumes)
        layout.addWidget(self.models)
        layout.addWidget(self.output)
        layout.addWidget(self.scan_button)
        layout.addWidget(self.models_button)
        layout.addWidget(self.model_name)
        layout.addWidget(self.import_button)
        layout.addWidget(self.recovery_button)
        layout.addWidget(self.progress)

    def _clear_recovery_offer(self):
        self.failed_import_name = None
        self.pending_recovery_name = None
        self.recovery_button.setEnabled(False)
        self.recovery_button.hide()

    def _recovery_status_finished(self, exit_code, exit_status):
        name = self.pending_recovery_name
        self.pending_recovery_name = None

        stdout = bytes(
            self.recovery_status_process.readAllStandardOutput()
        ).decode("utf-8", errors="replace").strip()
        self.recovery_status_process.readAllStandardError()

        if (
            name is not None
            and exit_status == QProcess.ExitStatus.NormalExit
            and exit_code == 0
            and stdout == "RECORDED"
            and self.active_import_name == name
            and self.volumes.currentItem() is not None
            and self.models.currentItem() is not None
            and self.models.currentItem().text() == self.active_import_filename
            and self.model_name.text() == name
        ):
            self.failed_import_name = name
            self.recovery_button.setEnabled(True)
            self.recovery_button.show()

        self._update_import_button()

    def _recovery_status_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.pending_recovery_name = None
            self._clear_recovery_offer()
            self._update_import_button()

    def _start_recovery_status_check(self, name):
        self._clear_recovery_offer()

        if (
            not name
            or self.recovery_status_process.state()
            != QProcess.ProcessState.NotRunning
        ):
            return

        self.pending_recovery_name = name
        self.import_button.setEnabled(False)
        self.recovery_status_process.start(
            "pkexec",
            [
                "/usr/bin/daia-model-import",
                "recovery-status",
                name,
                self.active_import_filename,
            ],
        )

    def _model_name_changed(self, *args):
        self._clear_recovery_offer()
        self._update_import_button()

    def _model_selection_changed(self, current, previous):
        self._clear_recovery_offer()

        name = (
            suggested_import_name(
                current.text(),
                current.data(Qt.ItemDataRole.UserRole),
            )
            if current is not None else ""
        )

        self.model_name.setText(name)

        self.model_name.setEnabled(
            current is not None
            and self.process.state() == QProcess.ProcessState.NotRunning
            and self.model_process.state() == QProcess.ProcessState.NotRunning
            and self.import_process.state() == QProcess.ProcessState.NotRunning
            and self.recovery_process.state() == QProcess.ProcessState.NotRunning
        )
        self._update_import_button()

    def _update_import_button(self, *args):
        valid_name = re.fullmatch(
            r"[A-Za-z0-9][A-Za-z0-9._-]*",
            self.model_name.text(),
        ) is not None

        self.import_button.setEnabled(
            valid_name
            and self.volumes.currentItem() is not None
            and self.models.currentItem() is not None
            and self.process.state() == QProcess.ProcessState.NotRunning
            and self.model_process.state() == QProcess.ProcessState.NotRunning
            and self.import_process.state() == QProcess.ProcessState.NotRunning
            and self.recovery_process.state() == QProcess.ProcessState.NotRunning
            and self.recovery_status_process.state()
            == QProcess.ProcessState.NotRunning
        )

    def review_import(self):
        if not self.import_button.isEnabled():
            return

        device = self.volumes.currentItem()
        model = self.models.currentItem()
        name = self.model_name.text()

        if device is None or model is None:
            return

        confirmation = QMessageBox.question(
            self,
            "Review GGUF import",
            "Source: " + device.text()
            + "\nGGUF file: " + model.text()
            + "\nOllama name: " + name
            + "\n\nContinue with model import?",
            QMessageBox.StandardButton.Yes
            | QMessageBox.StandardButton.No,
            QMessageBox.StandardButton.No,
        )

        if confirmation == QMessageBox.StandardButton.Yes:
            self.start_import(device.text(), model.text(), name)

    def start_import(self, device, filename, name):
        if (
            self.process.state() != QProcess.ProcessState.NotRunning
            or self.model_process.state() != QProcess.ProcessState.NotRunning
            or self.import_process.state() != QProcess.ProcessState.NotRunning
            or self.recovery_process.state() != QProcess.ProcessState.NotRunning
            or self.recovery_status_process.state()
            != QProcess.ProcessState.NotRunning
        ):
            return

        self._clear_recovery_offer()
        self.active_import_name = name
        self.active_import_filename = filename
        self.output.clear()
        self.output.hide()
        self.import_output_buffer = ""
        self.import_total_bytes = None
        self.import_copied_bytes = 0
        self.progress.setRange(0, 0)
        self.progress.show()
        self.status.setText("Waiting for authorization to import GGUF...")
        self.scan_button.setEnabled(False)
        self.models_button.setEnabled(False)
        self.import_button.setEnabled(False)
        self.volumes.setEnabled(False)
        self.models.setEnabled(False)
        self.model_name.setEnabled(False)

        self.import_process.start(
            "pkexec",
            [
                "/usr/bin/daia-model-import",
                device,
                filename,
                name,
            ],
        )

    def _read_import_progress(self):
        chunk = bytes(self.import_process.readAllStandardOutput()).decode(
            "utf-8", errors="replace"
        )
        self.import_output_buffer += chunk

        while "\n" in self.import_output_buffer:
            line, self.import_output_buffer = (
                self.import_output_buffer.split("\n", 1)
            )
            self._handle_import_progress_line(line.strip())

    def _handle_import_progress_line(self, line):
        if line.startswith("DAIA_PROGRESS_TOTAL_BYTES="):
            value = line.partition("=")[2]
            if value.isdecimal():
                self.import_total_bytes = int(value)
                self.progress.setRange(0, 100)
                self._update_copy_progress()

        elif line.startswith("DAIA_PROGRESS_BYTES="):
            value = line.partition("=")[2]
            if value.isdecimal():
                self.import_copied_bytes = int(value)
                self._update_copy_progress()

        elif line == "DAIA_PROGRESS_PHASE=registering":
            self.progress.setRange(0, 0)
            self.status.setText("Registering model with Ollama...")

    def _update_copy_progress(self):
        total = self.import_total_bytes

        if total is None or total <= 0:
            return

        percent = min(
            100,
            self.import_copied_bytes * 100 // total,
        )
        self.progress.setValue(percent)
        self.status.setText(f"Copying GGUF model: {percent}%")

    def _import_finished(self, exit_code, exit_status):
        self._read_import_progress()

        if self.import_output_buffer:
            self._handle_import_progress_line(
                self.import_output_buffer.strip()
            )
            self.import_output_buffer = ""

        stdout = ""
        stderr = bytes(self.import_process.readAllStandardError()).decode(
            "utf-8", errors="replace"
        )

        self.progress.hide()
        self.scan_button.setEnabled(True)
        self.volumes.setEnabled(True)
        self.models.setEnabled(True)
        self.models_button.setEnabled(
            self.volumes.currentItem() is not None
        )
        self.model_name.setEnabled(
            self.models.currentItem() is not None
        )
        self._update_import_button()

        if (
            exit_status == QProcess.ExitStatus.NormalExit
            and exit_code == 0
        ):
            self.failed_import_name = None
            self.status.setText("GGUF model imported successfully.")
        else:
            self.status.setText("GGUF model import failed.")
            # A failed import does not prove that a persisted model
            # realization exists. Recovery must be offered only after
            # an explicit backend eligibility check.
            self._clear_recovery_offer()
            self.output.setPlainText(
                stderr or stdout or
                "Authorization was cancelled or the import failed."
            )
            self.output.show()
            if (
                exit_status == QProcess.ExitStatus.NormalExit
                and exit_code not in (126, 127)
                and self.active_import_name is not None
            ):
                self._start_recovery_status_check(
                    self.active_import_name
                )

    def _import_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.progress.hide()
            self.active_import_name = None
            self.active_import_filename = None
            self._clear_recovery_offer()
            self.status.setText("Unable to start import authorization.")
            self.output.setPlainText(self.import_process.errorString())
            self.output.show()
            self.scan_button.setEnabled(True)
            self.volumes.setEnabled(True)
            self.models.setEnabled(True)
            self.models_button.setEnabled(
                self.volumes.currentItem() is not None
            )
            self.model_name.setEnabled(
                self.models.currentItem() is not None
            )
            self._update_import_button()

    def review_recovery(self):
        name = self.failed_import_name

        if (
            name is None
            or not self.recovery_button.isEnabled()
            or self.import_process.state() != QProcess.ProcessState.NotRunning
            or self.recovery_process.state() != QProcess.ProcessState.NotRunning
        ):
            return

        confirmation = QMessageBox.question(
            self,
            "Retry Ollama registration",
            "Retry registration for: " + name
            + "\n\nThis will not copy the GGUF file again."
            + "\n\nContinue?",
            QMessageBox.StandardButton.Yes
            | QMessageBox.StandardButton.No,
            QMessageBox.StandardButton.No,
        )

        if confirmation != QMessageBox.StandardButton.Yes:
            return

        self.start_recovery(name)

    def start_recovery(self, name):
        if (
            name != self.failed_import_name
            or name != self.active_import_name
            or self.model_name.text() != name
            or self.volumes.currentItem() is None
            or self.models.currentItem() is None
            or self.models.currentItem().text() != self.active_import_filename
            or self.process.state() != QProcess.ProcessState.NotRunning
            or self.model_process.state() != QProcess.ProcessState.NotRunning
            or self.import_process.state() != QProcess.ProcessState.NotRunning
            or self.recovery_process.state() != QProcess.ProcessState.NotRunning
            or self.recovery_status_process.state()
            != QProcess.ProcessState.NotRunning
        ):
            return

        self.output.clear()
        self.output.hide()
        self.status.setText("Waiting for recovery authorization...")
        self.scan_button.setEnabled(False)
        self.models_button.setEnabled(False)
        self.import_button.setEnabled(False)
        self.recovery_button.setEnabled(False)
        self.volumes.setEnabled(False)
        self.models.setEnabled(False)
        self.model_name.setEnabled(False)

        self.recovery_process.start(
            "pkexec",
            [
                "/usr/bin/daia-model-import",
                "resume-model",
                name,
            ],
        )

    def _recovery_finished(self, exit_code, exit_status):
        stdout = bytes(self.recovery_process.readAllStandardOutput()).decode(
            "utf-8", errors="replace"
        )
        stderr = bytes(self.recovery_process.readAllStandardError()).decode(
            "utf-8", errors="replace"
        )

        self.scan_button.setEnabled(True)
        self.volumes.setEnabled(True)
        self.models.setEnabled(True)
        self.models_button.setEnabled(
            self.volumes.currentItem() is not None
        )
        self.model_name.setEnabled(
            self.models.currentItem() is not None
        )
        self._update_import_button()

        if (
            exit_status == QProcess.ExitStatus.NormalExit
            and exit_code == 0
        ):
            self.failed_import_name = None
            self.recovery_button.hide()
            self.recovery_button.setEnabled(False)
            self.status.setText("Model recovery completed successfully.")
        else:
            self.status.setText("Model recovery failed.")
            self.output.setPlainText(
                stderr or stdout or
                "Authorization was cancelled or recovery failed."
            )
            self.output.show()
            authorization_cancelled = (
                exit_status != QProcess.ExitStatus.NormalExit
                or exit_code in (126, 127)
            )
            if authorization_cancelled:
                self._clear_recovery_offer()
            else:
                self.recovery_button.setEnabled(True)

    def _recovery_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.status.setText("Unable to start recovery authorization.")
            self.output.setPlainText(self.recovery_process.errorString())
            self.output.show()
            self.scan_button.setEnabled(True)
            self.volumes.setEnabled(True)
            self.models.setEnabled(True)
            self.models_button.setEnabled(
                self.volumes.currentItem() is not None
            )
            self.model_name.setEnabled(
                self.models.currentItem() is not None
            )
            self._clear_recovery_offer()
            self._update_import_button()

    def _volume_selection_changed(self, current, previous):
        self._clear_recovery_offer()
        self.models.clear()
        self.model_name.clear()
        self.model_name.setEnabled(False)
        self.import_button.setEnabled(False)
        self.models_button.setEnabled(
            current is not None
            and self.process.state() == QProcess.ProcessState.NotRunning
            and self.model_process.state() == QProcess.ProcessState.NotRunning
            and self.import_process.state() == QProcess.ProcessState.NotRunning
            and self.recovery_process.state() == QProcess.ProcessState.NotRunning
        )

    def find_models(self):
        if (
            self.process.state() != QProcess.ProcessState.NotRunning
            or self.model_process.state() != QProcess.ProcessState.NotRunning
            or self.import_process.state() != QProcess.ProcessState.NotRunning
            or self.recovery_process.state() != QProcess.ProcessState.NotRunning
            or self.recovery_status_process.state()
            != QProcess.ProcessState.NotRunning
        ):
            return

        selected = self.volumes.currentItem()
        if selected is None:
            return

        self._clear_recovery_offer()
        self.models.clear()
        self.model_name.clear()
        self.model_name.setEnabled(False)
        self.import_button.setEnabled(False)
        self.output.clear()
        self.output.hide()
        self.status.setText("Discovering GGUF models...")
        self.scan_button.setEnabled(False)
        self.models_button.setEnabled(False)
        self.volumes.setEnabled(False)

        self.model_process.start(
            "pkexec",
            [
                "/usr/bin/daia-model-import",
                "list-models",
                selected.text(),
                "--json",
            ],
        )

    def _models_finished(self, exit_code, exit_status):
        stdout = bytes(self.model_process.readAllStandardOutput()).decode(
            "utf-8", errors="replace"
        )
        stderr = bytes(self.model_process.readAllStandardError()).decode(
            "utf-8", errors="replace"
        )

        self.scan_button.setEnabled(True)
        self.volumes.setEnabled(True)
        self.models_button.setEnabled(
            self.volumes.currentItem() is not None
        )

        if (
            exit_status == QProcess.ExitStatus.NormalExit
            and exit_code == 0
        ):
            try:
                entries = json.loads(stdout)

                if not isinstance(entries, list):
                    raise ValueError("Expected model inventory array")

                discovered = []
                seen = set()

                for entry in entries:
                    if (
                        not isinstance(entry, dict)
                        or set(entry) != {"filename", "name"}
                    ):
                        raise ValueError("Invalid model inventory entry")

                    filename = entry["filename"]
                    name = entry["name"]

                    if (
                        not isinstance(filename, str)
                        or not filename.lower().endswith(".gguf")
                        or "/" in filename
                        or "\\" in filename
                        or any(
                            ord(ch) < 32 or 127 <= ord(ch) <= 159
                            for ch in filename
                        )
                        or filename in seen
                        or (name is not None and not isinstance(name, str))
                    ):
                        raise ValueError("Invalid or duplicate GGUF entry")

                    seen.add(filename)
                    discovered.append((filename, name))

            except (ValueError, TypeError):
                self.models.clear()
                self.model_name.clear()
                self.status.setText("Invalid GGUF model listing.")
                self.output.setPlainText(
                    "Restricted helper returned invalid model metadata."
                )
                self.output.show()
                return

            self.models.clear()

            for filename, name in discovered:
                item = QListWidgetItem(filename)
                item.setData(Qt.ItemDataRole.UserRole, name)

                if name:
                    item.setToolTip("Declared model name: " + name)

                self.models.addItem(item)

            self.status.setText(
                f"GGUF models found: {len(discovered)}"
            )
        else:
            self.status.setText("Unable to discover GGUF models.")
            self.output.setPlainText(
                stderr or stdout or
                "Authorization was cancelled or model discovery failed."
            )
            self.output.show()

    def _models_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.status.setText("Unable to start authorization helper.")
            self.output.setPlainText(
                self.model_process.errorString()
            )
            self.output.show()
            self.scan_button.setEnabled(True)
            self.volumes.setEnabled(True)
            self.models_button.setEnabled(
                self.volumes.currentItem() is not None
            )

    def scan(self):
        if self.process.state() != QProcess.ProcessState.NotRunning:
            return

        if self.model_process.state() != QProcess.ProcessState.NotRunning:
            return

        if self.import_process.state() != QProcess.ProcessState.NotRunning:
            return

        if self.recovery_process.state() != QProcess.ProcessState.NotRunning:
            return

        if self.recovery_status_process.state() != QProcess.ProcessState.NotRunning:
            return

        self._clear_recovery_offer()
        self.volumes.clear()
        self.models.clear()
        self.model_name.clear()
        self.model_name.setEnabled(False)
        self.import_button.setEnabled(False)
        self.models_button.setEnabled(False)
        self.output.clear()
        self.output.hide()
        self.status.setText("Scanning model source volumes...")
        self.scan_button.setEnabled(False)

        command = os.environ.get("DAIA_COMMAND", "/usr/bin/daia")
        self.process.start(command, ["model", "list-volumes"])

    def _finished(self, exit_code, exit_status):
        stdout = bytes(self.process.readAllStandardOutput()).decode(
            "utf-8", errors="replace"
        )
        stderr = bytes(self.process.readAllStandardError()).decode(
            "utf-8", errors="replace"
        )

        self.scan_button.setEnabled(True)

        if (
            exit_status == QProcess.ExitStatus.NormalExit
            and exit_code == 0
        ):
            paths = [line.strip() for line in stdout.splitlines() if line.strip()]

            if any(
                not path.startswith("/dev/")
                or path in ("/dev/", "/dev/.", "/dev/..")
                or "/" in path[len("/dev/"):]
                for path in paths
            ):
                self.status.setText("Invalid source-volume listing.")
                self.output.setPlainText(
                    "DAIA CLI returned an invalid device path."
                )
                self.output.show()
                return

            self.volumes.addItems(paths)
            self.status.setText(
                f"Model source volumes: {len(paths)}"
            )
        else:
            self.status.setText("Unable to discover model source volumes.")
            self.output.setPlainText(
                stderr or stdout or "Unknown CLI error."
            )
            self.output.show()

    def _process_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.status.setText("Unable to start DAIA CLI.")
            self.output.setPlainText(self.process.errorString())
            self.output.show()
            self.scan_button.setEnabled(True)


class BenchmarkTab(QWidget):
    """Run the existing Rust model benchmark asynchronously."""

    def __init__(self, parent=None):
        super().__init__(parent)

        self.process = QProcess(self)
        self.process.finished.connect(self._finished)
        self.process.errorOccurred.connect(self._process_error)

        self.status = QLabel("Enter an installed Ollama model name to benchmark.")
        self.model_name = QLineEdit()
        self.model_name.setPlaceholderText("Model name, e.g. example:latest")
        self.model_name.textChanged.connect(self._update_button)

        self.run_button = QPushButton("Run Benchmark")
        self.run_button.setEnabled(False)
        self.run_button.clicked.connect(self.run_benchmark)

        self.output = QTextEdit()
        self.output.setReadOnly(True)

        # The Installed tab launches this runner directly.
        # Results are displayed only in the browser.
        self.status.hide()
        self.model_name.hide()
        self.run_button.hide()
        self.output.hide()

    def _set_benchmark_status(self, message):
        self.status.setText(message)
        target = getattr(self, "status_target", None)
        if target is not None:
            target.setText(message)

    def _update_button(self):
        self.run_button.setEnabled(
            bool(self.model_name.text().strip())
            and self.process.state() == QProcess.ProcessState.NotRunning
        )

    def run_benchmark(self):
        if self.process.state() != QProcess.ProcessState.NotRunning:
            return

        name = self.model_name.text().strip()
        if not name:
            return

        self.output.clear()
        self._set_benchmark_status(f"Benchmarking {name}...")
        self.model_name.setEnabled(False)
        self.run_button.setEnabled(False)

        command = os.environ.get("DAIA_COMMAND", "/usr/bin/daia")
        self.process.start(
            command, ["model", "benchmark", name, "--events-jsonl"]
        )

    def _finished(self, exit_code, exit_status):
        stdout = bytes(self.process.readAllStandardOutput()).decode(
            "utf-8", errors="replace"
        )
        stderr = bytes(self.process.readAllStandardError()).decode(
            "utf-8", errors="replace"
        )

        self.model_name.setEnabled(True)
        self._update_button()

        if (
            exit_status == QProcess.ExitStatus.NormalExit
            and exit_code == 0
        ):
            try:
                manager_path = Path(__file__).resolve()
                if manager_path.parent == Path("/usr/bin"):
                    renderer_path = Path(
                        "/usr/libexec/daia/daia-benchmark-report.py"
                    )
                else:
                    renderer_path = manager_path.with_name(
                        "daia-benchmark-report.py"
                    )

                if not renderer_path.is_file() or renderer_path.is_symlink():
                    raise OSError("Benchmark report renderer unavailable")

                spec = importlib.util.spec_from_file_location(
                    "daia_benchmark_report", renderer_path
                )
                if spec is None or spec.loader is None:
                    raise ImportError("Unable to load benchmark renderer")

                renderer = importlib.util.module_from_spec(spec)
                spec.loader.exec_module(renderer)

                page = renderer.render_jsonl(stdout)

                with tempfile.NamedTemporaryFile(
                    mode="w",
                    encoding="utf-8",
                    suffix=".html",
                    prefix="daia-benchmark-",
                    delete=False,
                ) as report_file:
                    report_file.write(page)
                    report_path = Path(report_file.name)

                try:
                    browser_opened = webbrowser.open(report_path.as_uri())
                except Exception as error:
                    report_path.unlink(missing_ok=True)
                    raise OSError(
                        "Default browser launch failed"
                    ) from error
                if not browser_opened:
                    report_path.unlink(missing_ok=True)
                    raise OSError("Default browser could not be opened")

                self._set_benchmark_status(
                    "Benchmark completed. Browser report opened."
                )
                self.output.setPlainText(str(report_path))

            except (OSError, ValueError, ImportError) as error:
                self._set_benchmark_status("Benchmark report unavailable.")
                self.output.setPlainText(str(error))
        else:
            self._set_benchmark_status("Benchmark failed.")
            self.output.setPlainText(stderr or stdout or "Unknown CLI error.")

    def _process_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self._set_benchmark_status("Unable to start DAIA benchmark CLI.")
            self.output.setPlainText(self.process.errorString())
            self.model_name.setEnabled(True)
            self._update_button()

    def closeEvent(self, event):
        if self.process.state() != QProcess.ProcessState.NotRunning:
            self.process.terminate()
            if not self.process.waitForFinished(3000):
                self.process.kill()
                self.process.waitForFinished(3000)

        if self.process.state() != QProcess.ProcessState.NotRunning:
            event.ignore()
            return

        super().closeEvent(event)


class ExportTab(QWidget):
    """Read-only model selection until secure export execution is available."""

    def __init__(self, parent=None):
        super().__init__(parent)

        self.process = QProcess(self)
        self.process.finished.connect(self._finished)
        self.process.errorOccurred.connect(self._process_error)

        self.status = QLabel("Select Refresh to discover installed Ollama models.")
        self.models = QListWidget()
        self.destination = QLineEdit()
        self.destination.setReadOnly(True)
        self.destination.setPlaceholderText("Select an export destination folder")

        self.refresh_button = QPushButton("Refresh Models")
        self.refresh_button.clicked.connect(self.refresh)

        self.destination_button = QPushButton("Choose Destination")
        self.destination_button.clicked.connect(self.choose_destination)

        self.export_button = QPushButton("Export Model")
        self.export_button.setEnabled(False)
        self.export_button.setToolTip(
            "Export execution is disabled until authorization and isolation are verified."
        )

        layout = QVBoxLayout(self)
        layout.addWidget(self.status)
        layout.addWidget(self.models)
        layout.addWidget(self.refresh_button)
        layout.addWidget(self.destination)
        layout.addWidget(self.destination_button)
        layout.addWidget(self.export_button)

    def refresh(self):
        if self.process.state() != QProcess.ProcessState.NotRunning:
            return

        self.models.clear()
        self.status.setText("Loading installed Ollama models...")
        self.refresh_button.setEnabled(False)
        command = os.environ.get("DAIA_COMMAND", "/usr/bin/daia")
        self.process.start(command, ["model", "installed", "--json"])

    def _finished(self, exit_code, exit_status):
        stdout = bytes(self.process.readAllStandardOutput()).decode(
            "utf-8", errors="replace"
        )
        self.refresh_button.setEnabled(True)

        if exit_status != QProcess.ExitStatus.NormalExit or exit_code != 0:
            self.status.setText("Unable to load installed models.")
            return

        try:
            inventory = json.loads(stdout)
            if not isinstance(inventory, list):
                raise ValueError("Invalid inventory")
            names = []
            for entry in inventory:
                if not isinstance(entry, dict):
                    raise ValueError("Invalid model entry")
                name = entry.get("name")
                if not isinstance(name, str) or not name:
                    raise ValueError("Invalid model name")
                names.append(name)
        except (ValueError, TypeError):
            self.status.setText("Invalid installed-model inventory.")
            return

        self.models.addItems(names)
        self.status.setText(f"Installed Ollama models: {len(names)}")

    def _process_error(self, error):
        if error == QProcess.ProcessError.FailedToStart:
            self.refresh_button.setEnabled(True)
            self.status.setText("Unable to start DAIA CLI.")

    def choose_destination(self):
        directory = QFileDialog.getExistingDirectory(
            self, "Choose Model Export Destination"
        )
        if directory:
            self.destination.setText(directory)

    def closeEvent(self, event):
        if self.process.state() != QProcess.ProcessState.NotRunning:
            self.process.kill()
            self.process.waitForFinished(2000)
        super().closeEvent(event)


class ModelManager(QMainWindow):
    def __init__(self):
        super().__init__()

        self.setWindowTitle("DAIA Model Manager")
        self.resize(850, 560)

        tabs = QTabWidget()
        installed = InstalledTab()
        benchmark = BenchmarkTab(installed)
        installed.attach_benchmark(benchmark)
        tabs.addTab(installed, "Installed")
        tabs.addTab(ImportTab(), "Import")
        # Model Exporter remains deferred and is not exposed here.

        self.setCentralWidget(tabs)

    def closeEvent(self, event):
        self.centralWidget().widget(0).stop_recommendations()
        benchmark = self.centralWidget().widget(0).benchmark_tab
        if benchmark is not None:
            if not benchmark.close():
                event.ignore()
                return
        super().closeEvent(event)


def main():
    app = QApplication(sys.argv)
    window = ModelManager()
    window.show()
    return app.exec()


if __name__ == "__main__":
    sys.exit(main())
