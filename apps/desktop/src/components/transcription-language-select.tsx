import { multispeakerLanguage, parseTranscriptionLanguage, TRANSCRIPTION_LANGUAGE_LABELS } from "../app-view-model";
import { tr } from "../i18n";
import type { TranscriptionLanguage } from "../types";

type Props = {
  value: TranscriptionLanguage;
  onChange: (language: TranscriptionLanguage) => void;
  multispeaker?: boolean;
  disabled?: boolean;
  label?: string;
};

export function TranscriptionLanguageSelect({ value, onChange, multispeaker, disabled, label }: Props) {
  return <label>
    <span>{tr("app.transcription.language")}</span>
    <select aria-label={label ?? tr("app.transcription.language")} value={multispeaker ? multispeakerLanguage(value) : value}
      disabled={disabled} onChange={event => onChange(parseTranscriptionLanguage(event.target.value))}>
      {Object.entries(TRANSCRIPTION_LANGUAGE_LABELS).map(([language, key]) =>
        multispeaker && language === "zh-Hans" ? null : <option key={language} value={language}>{tr(key)}</option>)}
    </select>
  </label>;
}
