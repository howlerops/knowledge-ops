{{/* Chart name, truncated to the DNS label limit. */}}
{{- define "knowledge-ops.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/* Release-scoped resource name. */}}
{{- define "knowledge-ops.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{- define "knowledge-ops.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/* Labels that select the pod. Keep these stable: the StatefulSet selector cannot change. */}}
{{- define "knowledge-ops.selectorLabels" -}}
app.kubernetes.io/name: {{ include "knowledge-ops.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "knowledge-ops.labels" -}}
helm.sh/chart: {{ include "knowledge-ops.chart" . }}
{{ include "knowledge-ops.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
knowledge-ops/region: {{ .Values.region | quote }}
{{- end }}

{{- define "knowledge-ops.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "knowledge-ops.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{- define "knowledge-ops.image" -}}
{{- $tag := default .Chart.AppVersion .Values.image.tag }}
{{- printf "%s:%s" .Values.image.repository $tag }}
{{- end }}

{{/*
KO_SHUTDOWN_GRACE_SECONDS as a number: the setting, or the server's default (25). Zero is a real
value, so test for an empty string, not for falsehood.
*/}}
{{- define "knowledge-ops.shutdownGrace" -}}
{{- if eq (toString .Values.server.shutdownGraceSeconds) "" -}}
25
{{- else -}}
{{- int .Values.server.shutdownGraceSeconds -}}
{{- end -}}
{{- end }}
