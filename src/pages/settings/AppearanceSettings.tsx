import { ThemeSelectorSimple } from '@/components/ThemeSelector';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { useAnimatedBackgrounds } from '@/hooks/useAnimatedBackgrounds';
import { resetViewPreferences } from '@/lib/viewPreferences';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Link } from 'react-router-dom';
import { toast } from 'react-toastify';
import { SettingItem, SettingsSection } from './SettingsSection';

export function AppearanceSettings() {
  const { animatedBackgrounds, setAnimatedBackgrounds, prefersReducedMotion } =
    useAnimatedBackgrounds();

  return (
    <>
      <SettingsSection
        title={t`Theme`}
        description={t`Choose your preferred theme`}
      >
        <ThemeSelectorSimple />
        <div className='p-3'>
          <Button variant='outline' size='sm' asChild>
            <Link to='/themes'>
              <Trans>More Themes...</Trans>
            </Link>
          </Button>
        </div>
        <SettingItem
          label={t`Animated Backgrounds`}
          description={
            prefersReducedMotion
              ? t`Off because your system is set to reduce motion`
              : t`Play a theme's background animation while you are using Sage`
          }
          control={
            <Switch
              checked={animatedBackgrounds}
              disabled={prefersReducedMotion}
              onCheckedChange={setAnimatedBackgrounds}
            />
          }
        />
      </SettingsSection>

      <SettingsSection title={t`Lists`}>
        <SettingItem
          label={t`View Preferences`}
          description={t`Reset sorting, filters, page sizes, card sizes and view modes to their defaults`}
          control={
            <Button
              variant='outline'
              size='sm'
              onClick={() => {
                resetViewPreferences();
                toast.success(t`View preferences reset`);
              }}
            >
              <Trans>Reset</Trans>
            </Button>
          }
        />
      </SettingsSection>
    </>
  );
}
